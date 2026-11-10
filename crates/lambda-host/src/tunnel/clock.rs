//! A session clock on the host's persistent Tunnel device.

use std::sync::{Arc, Mutex, PoisonError};

use lambda_engine::plan::{BlockFrames, PlanConfig};
use lambda_engine::runtime::IoSide;
use lambda_model::ClockSource;
use lambda_protocol::BackendKind;

use super::TunnelIo;
use crate::audio::{Clock, ClockCounters, ClockError, ClockFailure, ClockInfo};

pub(crate) trait Backend: Send {
    fn plan(&self) -> Option<PlanConfig>;
    /// The size of the last cycle. Cheap: no device lock.
    fn block(&self) -> Option<BlockFrames> {
        self.plan().map(|plan| plan.block)
    }
    fn attach(&mut self, io: IoSide) -> Result<(), IoSide>;
    fn cycles(&self) -> u64;
    fn priority(&self) -> Option<i32>;
}

impl Backend for TunnelIo {
    fn plan(&self) -> Option<PlanConfig> {
        self.plan_config()
    }
    fn block(&self) -> Option<BlockFrames> {
        self.link.counters().block
    }
    fn attach(&mut self, io: IoSide) -> Result<(), IoSide> {
        self.attach(io)
    }
    fn cycles(&self) -> u64 {
        self.status().audio.cycles
    }
    fn priority(&self) -> Option<i32> {
        self.link.io_priority()
    }
}

pub(crate) struct TunnelClock<B: Backend = TunnelIo> {
    backend: Arc<Mutex<B>>,
    plan: PlanConfig,
    info: ClockInfo,
}

impl<B: Backend> TunnelClock<B> {
    pub(crate) fn open(backend: Arc<Mutex<B>>) -> Result<Self, ClockError> {
        let locked = backend.lock().unwrap_or_else(PoisonError::into_inner);
        let plan = locked.plan().ok_or(ClockError::TunnelWaiting)?;
        let info = ClockInfo {
            source: ClockSource::Tunnel,
            backend: BackendKind::Tunnel,
            device: "Tunnel".into(),
            rate: plan.rate,
            block: plan.block,
            io: plan.io,
            input_latency: 0,
            output_latency: 0,
            io_priority: locked.priority(),
            ports: quanta_audio_io::PortNames::default(),
            devices: None,
        };
        drop(locked);
        Ok(Self {
            backend,
            plan,
            info,
        })
    }
}

impl<B: Backend> Clock for TunnelClock<B> {
    fn info(&self) -> &ClockInfo {
        &self.info
    }
    fn workgroup(&self) -> Option<Arc<quanta_audio_io::Workgroup>> {
        None
    }
    fn start(&mut self, io: IoSide) -> Result<(), ClockError> {
        self.backend
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .attach(io)
            .map_err(|_| ClockError::TunnelBusy)
    }
    fn counters(&self) -> ClockCounters {
        let backend = self.backend.lock().unwrap_or_else(PoisonError::into_inner);
        let plan = backend.plan();
        ClockCounters {
            blocks: backend.cycles(),
            xruns: 0,
            failure: (plan != Some(self.plan)).then_some(ClockFailure::BlockChanged(
                plan.map_or(0, |plan| u32::from(plan.block.get())),
            )),
        }
    }
    /// A new cycle size. Receivers re-arm a protected group 1 s after the
    /// commit of a cycle change (Tunnel AB-30), so the new session must not
    /// wait for the next check to start.
    fn failed(&self) -> bool {
        let block = self
            .backend
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .block();
        block.is_some_and(|block| block != self.plan.block)
    }
}
