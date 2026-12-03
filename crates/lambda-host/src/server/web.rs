//! The web client's files on the control port. A connection that does not
//! ask for a WebSocket upgrade gets one of these files, or 404, and then
//! closes. See "Web client" in `docs/remote-control.md`.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};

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
pub(crate) struct WebFiles(HashMap<String, (&'static str, Vec<u8>)>);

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
        files: &mut HashMap<String, (&'static str, Vec<u8>)>,
        total: &mut u64,
    ) -> io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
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
                name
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
            *total += entry.metadata()?.len();
            if *total > MAX_FILES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the web client files are larger than 64 MiB",
                ));
            }
            files.insert(rel, (kind, std::fs::read(entry.path())?));
        }
        Ok(())
    }

    /// The file for a request path: `/` is `index.html`.
    fn get(&self, path: &str) -> Option<&(&'static str, Vec<u8>)> {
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
                return Ok(Head {
                    bytes,
                    upgrade,
                    method,
                    path,
                });
            }
            httparse::Status::Partial if bytes.len() > MAX_HEAD => return Err(invalid()),
            httparse::Status::Partial => {}
        }
    }
}

/// Answers a request that is not a WebSocket upgrade: the web file, or 404
/// (also when the server has no web files), or 405 for a method other
/// than GET.
///
/// # Errors
///
/// The write fails.
pub(crate) async fn answer<S: AsyncWrite + Unpin>(
    stream: &mut S,
    head: &Head,
    files: &WebFiles,
) -> io::Result<()> {
    let (status, kind, body): (&str, &str, &[u8]) = if head.method != "GET" {
        (
            "405 Method Not Allowed",
            "text/plain; charset=utf-8",
            b"GET only\n",
        )
    } else if let Some((kind, body)) = files.get(&head.path) {
        ("200 OK", kind, body)
    } else {
        ("404 Not Found", "text/plain; charset=utf-8", b"not found\n")
    };
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
         Cache-Control: no-cache\r\nX-Content-Type-Options: nosniff\r\n\
         Content-Security-Policy: {POLICY}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(body).await?;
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

    #[test]
    fn only_listed_names_are_served() {
        let mut files = WebFiles::default();
        files.0.insert(
            "index.html".into(),
            ("text/html; charset=utf-8", b"page".to_vec()),
        );
        assert!(files.get("/").is_some());
        assert!(files.get("/index.html?v=1").is_some());
        for path in [
            "/../index.html",
            "/x/index.html",
            "index.html",
            "/missing.js",
        ] {
            assert!(files.get(path).is_none(), "{path}");
        }
    }

    #[test]
    fn loads_nested_vite_assets_and_fonts_safely() {
        let dir = std::env::temp_dir().join(format!("lambda-web-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::create_dir_all(dir.join("fonts")).unwrap();
        std::fs::write(dir.join("index.html"), b"<!doctype html>").unwrap();
        std::fs::write(dir.join("assets/index.js"), b"console.log(1)").unwrap();
        std::fs::write(dir.join("fonts/Inter-Regular.ttf"), b"font").unwrap();
        std::fs::write(dir.join("assets/ignored.map"), b"sourcemap").unwrap();

        let files = WebFiles::load(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(files.get("/").unwrap().0, "text/html; charset=utf-8");
        assert_eq!(
            files.get("/assets/index.js").unwrap().0,
            "text/javascript; charset=utf-8"
        );
        assert_eq!(files.get("/fonts/Inter-Regular.ttf").unwrap().0, "font/ttf");
        assert!(files.get("/assets/ignored.map").is_none());
        assert!(files.get("/assets/../index.html").is_none());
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
