//! The web client's files on the control port. A connection that does not
//! ask for a WebSocket upgrade gets one of these files, or 404, and then
//! closes. See "Web client" in `docs/remote-control.md`.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::pin::Pin;
use std::task::{Context, Poll};

use lambda_client::wire;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio_tungstenite::tungstenite::http::StatusCode;

/// The largest request head that the server reads.
const MAX_HEAD: usize = 16 * 1024;
/// The largest total size of the web files.
const MAX_FILES: u64 = 64 * 1024 * 1024;
/// The page may load scripts, WebAssembly and connections from its own
/// origin only.
const POLICY: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; \
    style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; \
    frame-ancestors 'none'";

/// The files of the web client, read once at start: file name to type and
/// bytes. Only these exact names are served, so no request reaches
/// another file.
#[derive(Default)]
pub(crate) struct WebFiles(HashMap<String, WebFile>);

struct WebFile {
    kind: &'static str,
    immutable: bool,
    original: Representation,
    brotli: Option<Representation>,
}

struct Representation {
    bytes: Vec<u8>,
    etag: String,
}

impl Representation {
    fn read(path: &Path, size: u64, total: &mut u64) -> io::Result<Self> {
        if size > MAX_FILES - *total {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the web client files are larger than 64 MiB",
            ));
        }
        *total += size;
        let bytes = std::fs::read(path)?;
        let etag = format!("\"{}\"", wire::hex(&wire::fingerprint(&bytes)));
        Ok(Self { bytes, etag })
    }
}

// Keep this in sync with the output filenames in web/vite.config.ts.
fn fingerprinted(name: &str) -> bool {
    let Some((stem, extension)) = name
        .strip_prefix("assets/")
        .and_then(|s| s.rsplit_once('.'))
    else {
        return false;
    };
    matches!(extension, "js" | "css" | "wasm" | "woff2")
        && stem.rsplit_once('-').is_some_and(|(_, hash)| {
            hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

impl WebFiles {
    /// Reads the files with a known type in `dir` and its subdirectories
    /// (for example `assets/` and `fonts/` from the Vite build). Symlinks
    /// and unknown file types are skipped.
    ///
    /// # Errors
    ///
    /// The directory cannot be read, it has no `index.html`, or its files
    /// are larger than 64 MiB together.
    pub(crate) fn load(dir: &Path) -> io::Result<Self> {
        let mut files = HashMap::new();
        let mut total = 0;
        Self::walk(dir, "", &mut files, &mut total)?;
        if !files.contains_key("index.html") {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} has no index.html", dir.display()),
            ));
        }
        Ok(Self(files))
    }

    fn walk(
        dir: &Path,
        prefix: &str,
        files: &mut HashMap<String, WebFile>,
        total: &mut u64,
    ) -> io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let basename = entry.file_name();
            let Some(name) = basename.to_str() else {
                continue;
            };
            if name.starts_with('.') || name.contains('/') || name.contains('\\') || name == ".." {
                continue;
            }
            let file_type = entry.file_type()?;
            if file_type.is_symlink() {
                continue;
            }
            let rel = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            if file_type.is_dir() {
                Self::walk(&entry.path(), &rel, files, total)?;
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let Some(kind) = content_type(&rel) else {
                continue;
            };
            let original = Representation::read(&entry.path(), entry.metadata()?.len(), total)?;
            // A sidecar has no URL of its own. Skip symlinks just as for the original.
            let sidecar = dir.join(format!("{name}.br"));
            let brotli = match sidecar.symlink_metadata() {
                Ok(meta) if meta.is_file() => {
                    Some(Representation::read(&sidecar, meta.len(), total)?)
                }
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => None,
            };
            let immutable = fingerprinted(&rel);
            files.insert(
                rel,
                WebFile {
                    kind,
                    immutable,
                    original,
                    brotli,
                },
            );
        }
        Ok(())
    }

    /// The file for a request path: `/` is `index.html`.
    fn get(&self, path: &str) -> Option<&WebFile> {
        let name = path.split('?').next()?.strip_prefix('/')?;
        self.0
            .get(if name.is_empty() { "index.html" } else { name })
    }
}

fn content_type(name: &str) -> Option<&'static str> {
    Some(match name.rsplit_once('.')?.1 {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "wasm" => "application/wasm",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "ttf" => "font/ttf",
        "woff2" => "font/woff2",
        _ => return None,
    })
}

#[derive(Default)]
struct Encodings {
    br: Option<f32>,
    identity: Option<f32>,
    wildcard: Option<f32>,
}

impl Encodings {
    fn accept(&mut self, value: &str) {
        for item in value.split(',') {
            let (coding, quality) = match item.split_once(';') {
                None => (item, 1.0),
                Some((coding, weight)) => {
                    let q = weight
                        .split_once('=')
                        .filter(|(key, _)| key.trim().eq_ignore_ascii_case("q"))
                        .and_then(|(_, value)| value.trim().parse::<f32>().ok())
                        .filter(|q| (0.0..=1.0).contains(q))
                        .unwrap_or(0.0);
                    (coding, q)
                }
            };
            let coding = coding.trim();
            if coding.eq_ignore_ascii_case("br") {
                self.br = Some(quality);
            } else if coding.eq_ignore_ascii_case("identity") {
                self.identity = Some(quality);
            } else if coding == "*" {
                self.wildcard = Some(quality);
            }
        }
    }

    fn select<'a>(&self, file: &'a WebFile) -> Option<(&'a Representation, &'static str)> {
        let br = self.br.or(self.wildcard).unwrap_or(0.0);
        if br > 0.0
            && br >= self.identity.unwrap_or(0.0)
            && let Some(body) = &file.brotli
        {
            return Some((body, "Content-Encoding: br\r\n"));
        }
        // Identity is always a fallback unless explicitly excluded.
        (self.identity.or(self.wildcard).unwrap_or(1.0) > 0.0).then_some((&file.original, ""))
    }
}

/// A request head read before the WebSocket handshake.
pub(crate) struct Head {
    /// Every byte read from the stream. The WebSocket handshake reads them
    /// again through [`Prefixed`].
    pub(crate) bytes: Vec<u8>,
    /// True if the request asks for a WebSocket upgrade.
    pub(crate) upgrade: bool,
    /// The request method and path.
    method: String,
    path: String,
    encodings: Encodings,
    if_none_match: Vec<String>,
}

/// Reads one HTTP request head from `stream`.
///
/// # Errors
///
/// The stream fails or ends, or the head is not valid HTTP or is over
/// 16 KiB.
pub(crate) async fn read_head<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<Head> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "not an HTTP request");
    let mut bytes = Vec::with_capacity(1024);
    let mut chunk = [0; 1024];
    loop {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        bytes.extend_from_slice(&chunk[..read]);
        let mut headers = [httparse::EMPTY_HEADER; 32];
        let mut request = httparse::Request::new(&mut headers);
        match request.parse(&bytes).map_err(|_| invalid())? {
            httparse::Status::Complete(_) => {
                let upgrade = request.headers.iter().any(|header| {
                    header.name.eq_ignore_ascii_case("upgrade")
                        && header.value.eq_ignore_ascii_case(b"websocket")
                });
                let method = request.method.ok_or_else(invalid)?.to_owned();
                let path = request.path.ok_or_else(invalid)?.to_owned();
                let mut encodings = Encodings::default();
                let mut if_none_match = Vec::new();
                for header in request.headers.iter() {
                    let Ok(value) = str::from_utf8(header.value) else {
                        continue;
                    };
                    if header.name.eq_ignore_ascii_case("accept-encoding") {
                        encodings.accept(value);
                    } else if header.name.eq_ignore_ascii_case("if-none-match") {
                        if_none_match.push(value.to_owned());
                    }
                }
                return Ok(Head {
                    bytes,
                    upgrade,
                    method,
                    path,
                    encodings,
                    if_none_match,
                });
            }
            httparse::Status::Partial if bytes.len() > MAX_HEAD => return Err(invalid()),
            httparse::Status::Partial => {}
        }
    }
}

/// Answers one HTTP request, including content negotiation and cache validation.
///
/// # Errors
///
/// The write fails.
pub(crate) async fn answer<S: AsyncWrite + Unpin>(
    stream: &mut S,
    head: &Head,
    files: &WebFiles,
) -> io::Result<()> {
    let mut cache = "no-cache";
    let mut variant = String::new();
    let (status, kind, body): (StatusCode, &str, &[u8]) = if head.method != "GET" {
        (
            StatusCode::METHOD_NOT_ALLOWED,
            "text/plain; charset=utf-8",
            b"GET only\n",
        )
    } else if let Some(file) = files.get(&head.path) {
        if let Some((data, encoding)) = head.encodings.select(file) {
            if file.immutable {
                cache = "public, max-age=31536000, immutable";
            }
            variant = format!("{encoding}ETag: {}\r\n", data.etag);
            let unchanged = head
                .if_none_match
                .iter()
                .flat_map(|value| value.split(','))
                .map(str::trim)
                .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == data.etag);
            let status = if unchanged {
                StatusCode::NOT_MODIFIED
            } else {
                StatusCode::OK
            };
            (status, file.kind, &data.bytes)
        } else {
            (StatusCode::NOT_ACCEPTABLE, "text/plain; charset=utf-8", b"")
        }
    } else {
        (
            StatusCode::NOT_FOUND,
            "text/plain; charset=utf-8",
            b"not found\n",
        )
    };
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
         {variant}Vary: Accept-Encoding\r\nCache-Control: {cache}\r\nX-Content-Type-Options: nosniff\r\n\
         Content-Security-Policy: {POLICY}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    // On 304 the length describes the selected representation, with no body.
    if status != StatusCode::NOT_MODIFIED {
        stream.write_all(body).await?;
    }
    stream.shutdown().await
}

/// A stream that first gives back bytes that were already read from it.
pub(crate) struct Prefixed<S> {
    prefix: Vec<u8>,
    read: usize,
    inner: S,
}

impl<S> Prefixed<S> {
    pub(crate) const fn new(prefix: Vec<u8>, inner: S) -> Self {
        Self {
            prefix,
            read: 0,
            inner,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Prefixed<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if this.read < this.prefix.len() {
            let rest = &this.prefix[this.read..];
            let count = rest.len().min(buf.remaining());
            buf.put_slice(&rest[..count]);
            this.read += count;
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut this.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Prefixed<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn web_files() -> WebFiles {
        let dir = std::env::temp_dir().join(format!("lambda-web-test-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::create_dir_all(dir.join("fonts")).unwrap();
        std::fs::write(dir.join("index.html"), b"<!doctype html>").unwrap();
        std::fs::write(dir.join("assets/index.js"), b"console.log(1)").unwrap();
        std::fs::write(dir.join("assets/main-1234567890abcdef.js"), b"original").unwrap();
        std::fs::write(dir.join("assets/main-1234567890abcdef.js.br"), b"br").unwrap();
        std::fs::write(dir.join("fonts/Inter-Regular.woff2"), b"font").unwrap();
        std::fs::write(dir.join("assets/ignored.map"), b"sourcemap").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("../index.html", dir.join("assets/index.js.br")).unwrap();

        let files = WebFiles::load(&dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        files
    }

    #[test]
    fn loads_nested_vite_assets_and_fonts_safely() {
        let files = web_files();
        assert_eq!(files.get("/").unwrap().kind, "text/html; charset=utf-8");
        assert!(files.get("/index.html?v=1").is_some());
        assert!(files.get("/assets/index.js").unwrap().brotli.is_none());
        assert!(!files.get("/assets/index.js").unwrap().immutable);
        assert_eq!(
            files.get("/assets/index.js").unwrap().kind,
            "text/javascript; charset=utf-8"
        );
        assert_eq!(
            files.get("/fonts/Inter-Regular.woff2").unwrap().kind,
            "font/woff2"
        );
        for path in [
            "/../index.html",
            "/x/index.html",
            "index.html",
            "/missing.js",
            "/assets/ignored.map",
            "/assets/../index.html",
            "/assets/main-1234567890abcdef.js.br",
        ] {
            assert!(files.get(path).is_none(), "{path}");
        }
    }

    async fn get(files: &WebFiles, path: &str, headers: &str) -> String {
        let request = format!("GET {path} HTTP/1.1\r\nHost: x\r\n{headers}\r\n");
        let head = read_head(&mut request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        answer(&mut response, &head, files).await.unwrap();
        String::from_utf8(response).unwrap()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn negotiates_brotli_and_revalidates_by_representation() {
        let files = web_files();
        let url = "/assets/main-1234567890abcdef.js?v=1";
        let br = get(&files, url, "Accept-Encoding: gzip, BR\r\n").await;
        assert!(br.contains("Content-Encoding: br\r\n"));
        assert!(br.contains("Vary: Accept-Encoding\r\n"));
        assert!(br.contains("Cache-Control: public, max-age=31536000, immutable\r\n"));
        assert!(br.ends_with("\r\n\r\nbr"));
        for accept in ["", "xbr", "br;q=0, *", "identity;q=1, br;q=0.1"] {
            let headers = format!(
                "Accept-Encoding: {accept}\r\nIf-None-Match: {}\r\n",
                files.get(url).unwrap().brotli.as_ref().unwrap().etag
            );
            let response = get(&files, url, &headers).await;
            assert!(!response.contains("Content-Encoding:"));
            assert!(response.ends_with("\r\n\r\noriginal"));
        }
        let refused = get(&files, url, "Accept-Encoding: *;q=0\r\n").await;
        assert!(refused.starts_with("HTTP/1.1 406"));
        let index = get(&files, "/", "Accept-Encoding: br\r\n").await;
        assert!(index.contains("Cache-Control: no-cache\r\n"));
        let etag = index
            .lines()
            .find_map(|s| s.strip_prefix("ETag: "))
            .unwrap();
        let cached = get(
            &files,
            "/",
            &format!("If-None-Match: \"old\", W/{etag}\r\n"),
        )
        .await;
        assert!(cached.starts_with("HTTP/1.1 304"));
        assert!(cached.ends_with("\r\n\r\n"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_head_is_read_and_given_back_to_the_handshake() {
        let request = b"GET /control HTTP/1.1\r\nHost: x\r\nUpgrade: WebSocket\r\n\r\nrest";
        let mut stream = &request[..];
        let head = read_head(&mut stream).await.unwrap();
        assert!(head.upgrade);
        assert_eq!(head.path, "/control");
        let mut replayed = Vec::new();
        Prefixed::new(head.bytes, stream)
            .read_to_end(&mut replayed)
            .await
            .unwrap();
        assert_eq!(replayed, request);
    }
}
