//! Tunnel control adapted to the desktop shell's serializable network types.

use std::num::NonZeroU16;

use lambda_host::tunnel::{Query, TunnelControl};
use serde::Serialize;
use tunnel_device::{Adoption, Pending};
use tunnel_types::{
    ChannelRef, ClockState, DeviceRecord, DeviceState, EndpointId, EndpointKind, EndpointRecord,
    Route, RouteOpKind, TxnReply,
};

/// Opaque 16-byte endpoint key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct EndpointKey(pub [u8; 16]);

/// Direction of a Tunnel audio endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Direction {
    /// Transmits audio into the Tunnel fabric.
    Source,
    /// Receives audio from the Tunnel fabric.
    Sink,
}

/// Live adoption and clock lock state of the local Tunnel device.
#[allow(
    clippy::struct_excessive_bools,
    reason = "matches Tunnel DeviceStatus orthogonal status flags"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct NetStatus {
    /// Whether the device belongs to a Tunnel system.
    pub adopted: bool,
    /// Whether the device is registered with the system master.
    pub registered: bool,
    /// Whether this device is the current Tunnel clock master.
    pub master: bool,
    /// Whether PTP clock lock is achieved.
    pub locked: bool,
}

/// Summary of one Tunnel device on the network.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NetDevice {
    /// Device name.
    pub name: String,
    /// Hardware or software model name.
    pub model: String,
    /// Whether the device is currently online.
    pub online: bool,
}

/// Summary of one Tunnel source or sink endpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NetEndpoint {
    /// Unique endpoint identifier.
    pub id: EndpointKey,
    /// Source or sink direction.
    pub direction: Direction,
    /// Human-readable label.
    pub label: String,
    /// Owning device name, when known.
    pub device: Option<String>,
    /// Number of audio channels in this endpoint.
    pub channels: u16,
}

/// Reference to one channel on a Tunnel endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct NetChannel {
    /// Endpoint identifier.
    pub endpoint: EndpointKey,
    /// Zero-based channel index.
    pub channel: u16,
}

/// A single channel-to-channel Tunnel route.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct NetRoute {
    /// Transmitting channel.
    pub source: NetChannel,
    /// Receiving channel.
    pub sink: NetChannel,
}

/// Contiguous span of routes between one source and one sink.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct NetRouteSpan {
    /// Starting transmitting channel.
    pub source: NetChannel,
    /// Starting receiving channel.
    pub sink: NetChannel,
    /// Number of consecutive routed channels.
    pub count: NonZeroU16,
}

/// Route mutation operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteOp {
    /// Add routes.
    Add,
    /// Remove routes.
    Remove,
}

/// Target of a route change involving Lambda's own Tunnel endpoints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteRequest {
    /// Route a remote source into Lambda's inputs starting at `input`.
    Into {
        /// Remote source channel.
        source: NetChannel,
        /// Starting Lambda input channel.
        input: u16,
    },
    /// Route Lambda's outputs starting at `output` to a remote sink.
    From {
        /// Starting Lambda output channel.
        output: u16,
        /// Remote sink channel.
        sink: NetChannel,
    },
}

/// Snapshot of the Tunnel fabric state exposed to the operator UI.
#[derive(Clone, Debug, Serialize)]
pub struct NetworkState {
    /// Local Tunnel device clock/adoption status.
    pub status: Option<NetStatus>,
    /// Endpoint key for Lambda's inputs.
    pub inputs: EndpointKey,
    /// Endpoint key for Lambda's outputs.
    pub outputs: EndpointKey,
    /// Discovered Tunnel devices.
    pub devices: Vec<NetDevice>,
    /// Discovered Tunnel endpoints.
    pub endpoints: Vec<NetEndpoint>,
    /// Active Tunnel routes.
    pub routes: Vec<NetRoute>,
    /// True while a query or route transaction is in flight.
    pub busy: bool,
    /// Last network error, if any.
    pub error: Option<String>,
}

impl NetworkState {
    /// Finds an endpoint by key.
    pub fn endpoint(&self, id: EndpointKey) -> Option<&NetEndpoint> {
        self.endpoints.iter().find(|endpoint| endpoint.id == id)
    }

    /// Groups active routes targeting Lambda's inputs into contiguous spans.
    pub fn into_lambda(&self) -> Vec<NetRouteSpan> {
        let mut routes: Vec<NetRoute> = self
            .routes
            .iter()
            .copied()
            .filter(|route| route.sink.endpoint == self.inputs)
            .collect();
        routes.sort_unstable_by_key(|route| {
            (
                route.sink.channel,
                route.source.endpoint.0,
                route.source.channel,
            )
        });
        let mut spans: Vec<NetRouteSpan> = Vec::new();
        for route in routes {
            if let Some(last) = spans.last_mut()
                && last.source.endpoint == route.source.endpoint
                && last.source.channel.checked_add(last.count.get()) == Some(route.source.channel)
                && last.sink.channel.checked_add(last.count.get()) == Some(route.sink.channel)
                && let Some(next) = last.count.checked_add(1)
            {
                last.count = next;
                continue;
            }
            spans.push(NetRouteSpan {
                source: route.source,
                sink: route.sink,
                count: NonZeroU16::MIN,
            });
        }
        spans
    }
}

/// Polls Tunnel queries and route replies without waiting on the UI thread.
pub struct TunnelNetwork {
    control: TunnelControl,
    state: NetworkState,
    devices: Vec<DeviceRecord>,
    endpoints: Vec<EndpointRecord>,
    device_query: Option<Query<Vec<DeviceRecord>>>,
    endpoint_query: Option<Query<Vec<EndpointRecord>>>,
    route_query: Option<Query<Vec<Route>>>,
    transaction: Option<Pending<TxnReply>>,
}

impl TunnelNetwork {
    /// Uses the host's control. The first refresh starts the queries.
    pub fn new(control: TunnelControl) -> Self {
        let endpoints = control.endpoints();
        Self {
            control,
            state: NetworkState {
                status: None,
                inputs: EndpointKey(endpoints.inputs.0),
                outputs: EndpointKey(endpoints.outputs.0),
                devices: Vec::new(),
                endpoints: Vec::new(),
                routes: Vec::new(),
                busy: false,
                error: None,
            },
            devices: Vec::new(),
            endpoints: Vec::new(),
            device_query: None,
            endpoint_query: None,
            route_query: None,
            transaction: None,
        }
    }

    fn poll(&mut self) {
        self.state.status = self.control.status().map(|status| NetStatus {
            adopted: matches!(status.device.adoption, Adoption::Adopted { .. }),
            registered: status.device.registered,
            master: status.device.master,
            locked: status.device.clock == Some(ClockState::Locked),
        });
        if let Some(query) = &mut self.device_query
            && let Some(reply) = query.try_take()
        {
            self.device_query = None;
            match reply {
                Ok(devices) => {
                    self.state.devices = devices
                        .iter()
                        .map(|device| NetDevice {
                            name: device.info.name.clone(),
                            model: device.info.model.clone(),
                            online: device.state == DeviceState::Online,
                        })
                        .collect();
                    self.devices = devices;
                }
                Err(error) => {
                    self.state.error = Some(format!("Cannot read Tunnel devices: {error}"));
                }
            }
        }
        if let Some(query) = &mut self.endpoint_query
            && let Some(reply) = query.try_take()
        {
            self.endpoint_query = None;
            match reply {
                Ok(endpoints) => self.endpoints = endpoints,
                Err(error) => {
                    self.state.error = Some(format!("Cannot read Tunnel endpoints: {error}"));
                }
            }
        }
        self.state.endpoints = self
            .endpoints
            .iter()
            .map(|endpoint| endpoint_view(endpoint, &self.devices))
            .collect();
        if let Some(query) = &mut self.route_query
            && let Some(reply) = query.try_take()
        {
            self.route_query = None;
            match reply {
                Ok(routes) => {
                    self.state.routes = routes
                        .into_iter()
                        .map(|route| NetRoute {
                            source: NetChannel {
                                endpoint: EndpointKey(route.source.endpoint.0),
                                channel: route.source.channel,
                            },
                            sink: NetChannel {
                                endpoint: EndpointKey(route.sink.endpoint.0),
                                channel: route.sink.channel,
                            },
                        })
                        .collect();
                }
                Err(error) => {
                    self.state.error = Some(format!("Cannot read Tunnel routes: {error}"));
                }
            }
        }
        if let Some(pending) = &mut self.transaction
            && let Some(reply) = pending.try_take()
        {
            self.transaction = None;
            match reply {
                Ok(_) => self.refresh(),
                Err(error) => {
                    self.state.error = Some(format!("The Tunnel route was not changed: {error}"));
                }
            }
        }
        self.state.busy = self.device_query.is_some()
            || self.endpoint_query.is_some()
            || self.route_query.is_some()
            || self.transaction.is_some();
    }

    /// Polls pending replies and returns the latest network snapshot.
    pub fn state(&mut self) -> &NetworkState {
        self.poll();
        &self.state
    }

    /// Starts asynchronous queries for devices, endpoints, and routes.
    pub fn refresh(&mut self) {
        self.state.error = None;
        if self.device_query.is_none() {
            self.device_query = Some(self.control.devices());
        }
        if self.endpoint_query.is_none() {
            self.endpoint_query = Some(self.control.all_endpoints());
        }
        if self.route_query.is_none() {
            self.route_query = Some(self.control.routes());
        }
        self.state.busy = true;
    }

    /// Submits a route add/remove transaction.
    pub fn route(&mut self, op: RouteOp, request: RouteRequest, count: NonZeroU16) {
        if self.transaction.is_some() {
            self.state.error = Some("Wait for the current route request to finish.".into());
            return;
        }
        let op = match op {
            RouteOp::Add => RouteOpKind::Add,
            RouteOp::Remove => RouteOpKind::Remove,
        };
        self.transaction = Some(match request {
            RouteRequest::Into { source, input } => self.control.route_into(
                op,
                ChannelRef {
                    endpoint: EndpointId(source.endpoint.0),
                    channel: source.channel,
                },
                input,
                count,
            ),
            RouteRequest::From { output, sink } => self.control.route_from(
                op,
                output,
                ChannelRef {
                    endpoint: EndpointId(sink.endpoint.0),
                    channel: sink.channel,
                },
                count,
            ),
        });
        self.state.error = None;
        self.state.busy = true;
    }
}

fn endpoint_view(endpoint: &EndpointRecord, devices: &[DeviceRecord]) -> NetEndpoint {
    NetEndpoint {
        id: EndpointKey(endpoint.decl.id.0),
        direction: match endpoint.decl.kind {
            EndpointKind::Source => Direction::Source,
            EndpointKind::Sink => Direction::Sink,
        },
        label: endpoint.decl.label.clone(),
        device: endpoint
            .active_host
            .and_then(|id| devices.iter().find(|device| device.device == id))
            .map(|device| device.info.name.clone()),
        channels: endpoint.decl.channel_count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_host::tunnel::Endpoints;
    use std::time::Duration;
    use tunnel_device::{SimDeviceSpec, SimSystem};
    use tunnel_types::{EndpointDecl, SampleRate};

    fn settle(sim: &mut SimSystem, network: &mut TunnelNetwork) -> NetworkState {
        for _ in 0..300 {
            sim.run_for(Duration::from_millis(100));
            if !network.state().busy {
                let state = network.state().clone();
                assert!(state.error.is_none(), "{:?}", state.error);
                return state;
            }
        }
        panic!("the adapter did not receive its replies");
    }

    #[test]
    fn simulated_routes_preserve_endpoint_ids_channels_and_counts() {
        let endpoints = Endpoints {
            inputs: EndpointId([1; 16]),
            outputs: EndpointId([2; 16]),
        };
        let source = EndpointId([3; 16]);
        let mut sim = SimSystem::new(42);
        let mut lambda = SimDeviceSpec::host("Lambda", [10, 0, 0, 1]);
        lambda.config.endpoints = endpoints.decls();
        let lambda = sim.add_device(lambda).unwrap();
        let mut stagebox = SimDeviceSpec::host("Stage", [10, 0, 0, 2]);
        stagebox.config.endpoints.push(EndpointDecl {
            id: source,
            kind: EndpointKind::Source,
            channel_count: 8,
            label: "Stage inputs".into(),
            channel_labels: None,
        });
        let stagebox = sim.add_device(stagebox).unwrap();
        sim.create_system(lambda, SampleRate::Hz96000).unwrap();
        sim.adopt(lambda, stagebox).unwrap();
        sim.run_for(Duration::from_secs(15));
        let control = TunnelControl::new(sim.device_client(lambda).unwrap(), endpoints);
        let mut network = TunnelNetwork::new(control);
        network.refresh();
        let state = settle(&mut sim, &mut network);
        assert_eq!(state.inputs, EndpointKey(endpoints.inputs.0));
        let endpoint = state.endpoint(EndpointKey(source.0)).unwrap();
        assert_eq!(
            (
                endpoint.direction,
                endpoint.channels,
                endpoint.device.as_deref()
            ),
            (Direction::Source, 8, Some("Stage"))
        );
        let request = RouteRequest::Into {
            source: NetChannel {
                endpoint: EndpointKey(source.0),
                channel: 2,
            },
            input: 5,
        };
        network.route(RouteOp::Add, request, NonZeroU16::new(3).unwrap());
        let state = settle(&mut sim, &mut network);
        assert_eq!(state.routes.len(), 3);
        assert_eq!(state.into_lambda()[0].source.channel, 2);
        assert_eq!(state.into_lambda()[0].sink.channel, 5);
        assert_eq!(state.into_lambda()[0].count.get(), 3);
        network.route(RouteOp::Remove, request, NonZeroU16::new(3).unwrap());
        assert!(settle(&mut sim, &mut network).routes.is_empty());
    }
}
