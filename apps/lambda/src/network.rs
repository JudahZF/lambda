//! Tunnel control adapted to the operator UI's network types.

use std::num::NonZeroU16;

use lambda_host::tunnel::{Query, TunnelControl};
use lambda_ui::network::{
    Direction, EndpointKey, NetChannel, NetDevice, NetEndpoint, NetRoute, NetStatus, NetworkLink,
    NetworkState, RouteOp, RouteRequest,
};
use tunnel_device::{Adoption, Pending};
use tunnel_types::{
    ChannelRef, ClockState, DeviceRecord, DeviceState, EndpointId, EndpointKind, EndpointRecord,
    Route, RouteOpKind, TxnReply,
};

/// Polls Tunnel queries and route replies without waiting on the UI thread.
/// The host must supply the control of its own persistent Tunnel device.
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
    /// Uses the host's control. The first screen refresh starts the queries.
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
}

impl NetworkLink for TunnelNetwork {
    fn state(&mut self) -> &NetworkState {
        self.poll();
        &self.state
    }

    fn refresh(&mut self) {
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

    fn route(&mut self, op: RouteOp, request: RouteRequest, count: NonZeroU16) {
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
