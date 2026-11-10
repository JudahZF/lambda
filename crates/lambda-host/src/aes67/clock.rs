//! A session clock on the host's AES67 I/O.

use std::sync::{Arc, Mutex, PoisonError};

use lambda_engine::runtime::IoSide;
use lambda_model::{ClockSource, PtpDomain, SampleRate};
use lambda_protocol::BackendKind;

use super::Aes67Io;
use crate::audio::{Clock, ClockCounters, ClockError, ClockInfo, aes67_format};

/// The AES67 clock of one session. The AES67 I/O lives longer.
pub(crate) struct Aes67Clock {
    io: Arc<Mutex<Aes67Io>>,
    info: ClockInfo,
}

impl Aes67Clock {
    /// A clock at the show's rate: AES67 has no rate of its own.
    pub(crate) fn open(io: Arc<Mutex<Aes67Io>>, rate: SampleRate, domain: PtpDomain) -> Self {
        let (block, channels) = aes67_format(rate);
        let io_priority = io.lock().unwrap_or_else(PoisonError::into_inner).priority();
        Self {
            info: ClockInfo {
                source: ClockSource::Aes67 { domain },
                backend: BackendKind::Aes67,
                device: "AES67".into(),
                rate,
                block,
                io: channels,
                input_latency: 0,
                output_latency: 0,
                io_priority,
                ports: quanta_audio_io::PortNames::default(),
                devices: None,
            },
            io,
        }
    }
}

impl Drop for Aes67Clock {
    /// The session has stopped its engine: the block thread stops calling
    /// its I/O side.
    fn drop(&mut self) {
        self.io
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .detach();
    }
}

impl Clock for Aes67Clock {
    fn info(&self) -> &ClockInfo {
        &self.info
    }

    fn workgroup(&self) -> Option<Arc<quanta_audio_io::Workgroup>> {
        None
    }

    fn start(&mut self, io: IoSide) -> Result<(), ClockError> {
        self.io
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .attach(io, self.info.rate)
            .map_err(|_| ClockError::Aes67Busy)
    }

    fn counters(&self) -> ClockCounters {
        let io = self.io.lock().unwrap_or_else(PoisonError::into_inner);
        ClockCounters {
            blocks: io.blocks(),
            xruns: io.late(),
            failure: None,
        }
    }
}
