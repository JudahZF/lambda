//! Route requests, queries and status for the UI.

use std::num::NonZeroU16;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use tunnel_device::{Client, ClientError, Device, Pending};
use tunnel_types::cbor::{self, CborError};
use tunnel_types::{
    ChannelRef, DeviceRecord, EndpointRecord, FlowRecord, ProtectGroups, ProtectRecord, QueryKind,
    Route, RouteOp, RouteOpKind, RouteRange, TxnReply,
};

use super::app::Shared;
use super::{Endpoints, TunnelStatus};

/// A query reply that has not come yet. Poll it with
/// [`Query::try_take`].
pub struct Query<T> {
    poll: Box<dyn FnMut() -> Option<Result<T, ClientError>> + Send>,
}

impl<T> std::fmt::Debug for Query<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Query").finish_non_exhaustive()
    }
}

impl<T> Query<T> {
    /// The reply, once it has come. No wait.
    pub fn try_take(&mut self) -> Option<Result<T, ClientError>> {
        (self.poll)()
    }
}

/// Sends route requests and queries to the Tunnel master as the Lambda
/// device, and reads the device status. Requests do not block: each gives
/// a [`Pending`] or a [`Query`] to poll.
pub struct TunnelControl {
    client: Client,
    endpoints: Endpoints,
    /// The device while it runs. Empty for a control made with
    /// [`TunnelControl::new`].
    device: Weak<Mutex<Device>>,
    audio: Option<Arc<Shared>>,
}

impl std::fmt::Debug for TunnelControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TunnelControl")
            .field("endpoints", &self.endpoints)
            .finish_non_exhaustive()
    }
}

impl TunnelControl {
    /// A control that sends through `client` for the device with
    /// `endpoints`. It has no status: [`TunnelIo::control`](super::TunnelIo::control)
    /// makes one that has.
    pub fn new(client: Client, endpoints: Endpoints) -> Self {
        Self {
            client,
            endpoints,
            device: Weak::new(),
            audio: None,
        }
    }

    pub(super) fn with_status(mut self, device: Weak<Mutex<Device>>, audio: Arc<Shared>) -> Self {
        self.device = device;
        self.audio = Some(audio);
        self
    }

    /// The IDs of "Lambda inputs" and "Lambda outputs".
    pub fn endpoints(&self) -> Endpoints {
        self.endpoints
    }

    /// The device and audio state, or `None` when the device has stopped
    /// or this control has no device.
    pub fn status(&self) -> Option<TunnelStatus> {
        let device = self.device.upgrade()?;
        let device = device
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .status();
        Some(TunnelStatus {
            device,
            audio: self.audio.as_ref()?.counters(),
        })
    }

    /// Every device of the system, in device order.
    pub fn devices(&self) -> Query<Vec<DeviceRecord>> {
        query(&self.client, QueryKind::Devices, |bytes| {
            cbor::decode(bytes)
        })
    }

    /// Every declared endpoint of the system, in endpoint ID order.
    pub fn all_endpoints(&self) -> Query<Vec<EndpointRecord>> {
        query(&self.client, QueryKind::Endpoints, |bytes| {
            cbor::decode(bytes)
        })
    }

    /// Every flow of the system, with its declared latency.
    pub fn flows(&self) -> Query<Vec<FlowRecord>> {
        query(&self.client, QueryKind::Flows, |bytes| cbor::decode(bytes))
    }

    /// Every route of the system, in sink channel order.
    pub fn routes(&self) -> Query<Vec<Route>> {
        query(&self.client, QueryKind::Routes, |bytes| cbor::decode(bytes))
    }

    /// Every protected group, with the side that the master holds for it
    /// (Tunnel ROUTE-91), in group order.
    pub fn protection(&self) -> Query<Vec<ProtectRecord>> {
        query(&self.client, QueryKind::Protection, |bytes| {
            cbor::decode(bytes)
        })
    }

    /// Replaces every protected group of the system (Tunnel ROUTE-86).
    pub fn set_protection(&self, groups: ProtectGroups) -> Pending<TxnReply> {
        self.client.set_protection(groups)
    }

    /// Adds or removes routes from `count` source channels, from `source`
    /// on, to "Lambda inputs" channels from `input` on.
    pub fn route_into(
        &self,
        kind: RouteOpKind,
        source: ChannelRef,
        input: u16,
        count: NonZeroU16,
    ) -> Pending<TxnReply> {
        self.route(kind, source, self.endpoints.inputs, input, count)
    }

    /// Adds or removes routes from `count` "Lambda outputs" channels, from
    /// `output` on, to sink channels from `sink` on.
    pub fn route_from(
        &self,
        kind: RouteOpKind,
        output: u16,
        sink: ChannelRef,
        count: NonZeroU16,
    ) -> Pending<TxnReply> {
        let source = ChannelRef {
            endpoint: self.endpoints.outputs,
            channel: output,
        };
        self.route(kind, source, sink.endpoint, sink.channel, count)
    }

    fn route(
        &self,
        kind: RouteOpKind,
        source: ChannelRef,
        sink: tunnel_types::EndpointId,
        sink_first: u16,
        count: NonZeroU16,
    ) -> Pending<TxnReply> {
        self.client.route(vec![RouteOp {
            kind,
            range: RouteRange {
                source: source.endpoint,
                source_first: source.channel,
                sink,
                sink_first,
                count,
            },
        }])
    }
}

/// Sends a query through `client` and decodes its reply with `decode`. The
/// client gives the reply as a tunnel-routing value; lambda-host reads it
/// through its CBOR form, with the tunnel-types record types.
pub(super) fn query<T: 'static>(
    client: &Client,
    kind: QueryKind,
    decode: fn(&[u8]) -> Result<T, CborError>,
) -> Query<T> {
    let mut pending = client.query(kind, None);
    Query {
        poll: Box::new(move || {
            pending.try_take().map(|reply| {
                reply.and_then(|value| {
                    decode(&value.encode()).map_err(|_| ClientError::BadReply("query result"))
                })
            })
        }),
    }
}
