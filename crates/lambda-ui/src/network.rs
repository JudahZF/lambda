//! The Tunnel network, as the Network screen sees it.
//!
//! The engine has two fixed Tunnel endpoints: "Lambda inputs" (a sink) and
//! "Lambda outputs" (a source). The Lambda UI is a Tunnel client: it asks
//! the Tunnel master for routes into the inputs and from the outputs. The
//! desktop app implements [`NetworkLink`] on its Tunnel control; without
//! one the screen hides. `lambda-ui` does not depend on Tunnel.

use std::num::NonZeroU16;

/// The 16-byte ID of a Tunnel endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EndpointKey(pub [u8; 16]);

/// What an endpoint does with its channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// It publishes channels: routes start here.
    Source,
    /// It subscribes to channels: routes end here.
    Sink,
}

/// A declared endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetEndpoint {
    /// The ID.
    pub id: EndpointKey,
    /// Source or sink.
    pub direction: Direction,
    /// The operator label.
    pub label: String,
    /// The name of the device that hosts it, if one does.
    pub device: Option<String>,
    /// The channel count, at least 1.
    pub channels: u16,
}

/// A device of the Tunnel system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetDevice {
    /// The operator name.
    pub name: String,
    /// The model.
    pub model: String,
    /// True while the master has it registered.
    pub online: bool,
}

/// One mono channel of an endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NetChannel {
    /// The endpoint.
    pub endpoint: EndpointKey,
    /// The 0-based channel.
    pub channel: u16,
}

/// A route from one source channel to one sink channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NetRoute {
    /// The source channel.
    pub source: NetChannel,
    /// The sink channel.
    pub sink: NetChannel,
}

/// Consecutive routes: `count` source channels from `source` on, to sink
/// channels from `sink` on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteRun {
    /// The first source channel.
    pub source: NetChannel,
    /// The first sink channel.
    pub sink: NetChannel,
    /// The channel count, at least 1.
    pub count: NonZeroU16,
}

/// The state of the engine's Tunnel device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "four independent facts that the screen shows as yes or no"
)]
pub struct NetStatus {
    /// The device is in a Tunnel system.
    pub adopted: bool,
    /// The master has the device registered.
    pub registered: bool,
    /// The device is the master.
    pub master: bool,
    /// The device clock follows the grandmaster.
    pub locked: bool,
}

/// What the Network screen shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkState {
    /// The device state, or `None` when the device does not run.
    pub status: Option<NetStatus>,
    /// "Lambda inputs", the engine's sink endpoint.
    pub inputs: EndpointKey,
    /// "Lambda outputs", the engine's source endpoint.
    pub outputs: EndpointKey,
    /// Every device of the system.
    pub devices: Vec<NetDevice>,
    /// Every declared endpoint.
    pub endpoints: Vec<NetEndpoint>,
    /// Every route.
    pub routes: Vec<NetRoute>,
    /// True while a query or a route request waits for its reply.
    pub busy: bool,
    /// The latest error, in plain words.
    pub error: Option<String>,
}

impl NetworkState {
    /// The routes into "Lambda inputs", as runs.
    pub fn into_lambda(&self) -> Vec<RouteRun> {
        runs(
            self.routes
                .iter()
                .filter(|route| route.sink.endpoint == self.inputs),
        )
    }

    /// The routes from "Lambda outputs", as runs.
    pub fn from_lambda(&self) -> Vec<RouteRun> {
        runs(
            self.routes
                .iter()
                .filter(|route| route.source.endpoint == self.outputs),
        )
    }

    /// The endpoint with `id`.
    pub fn endpoint(&self, id: EndpointKey) -> Option<&NetEndpoint> {
        self.endpoints.iter().find(|endpoint| endpoint.id == id)
    }
}

/// Add or remove.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteOp {
    /// Add the routes.
    Add,
    /// Remove the routes.
    Remove,
}

/// Routes that touch the engine, by their first channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteRequest {
    /// From source channels on, into "Lambda inputs" from `input` on.
    Into {
        /// The first source channel.
        source: NetChannel,
        /// The first channel of "Lambda inputs".
        input: u16,
    },
    /// From "Lambda outputs" from `output` on, to sink channels on.
    From {
        /// The first channel of "Lambda outputs".
        output: u16,
        /// The first sink channel.
        sink: NetChannel,
    },
}

/// The engine's Tunnel control, given by the desktop app. No method may
/// block.
pub trait NetworkLink {
    /// The latest known state. Takes the replies that came.
    fn state(&mut self) -> &NetworkState;

    /// Asks the master for the devices, endpoints and routes again.
    fn refresh(&mut self);

    /// Asks the master to add or remove `count` routes.
    fn route(&mut self, op: RouteOp, request: RouteRequest, count: NonZeroU16);
}

/// Groups routes into runs: consecutive source channels of one endpoint
/// to consecutive sink channels of one endpoint, in sink order.
pub fn runs<'a>(routes: impl Iterator<Item = &'a NetRoute>) -> Vec<RouteRun> {
    let mut routes: Vec<NetRoute> = routes.copied().collect();
    routes.sort_unstable_by_key(|route| (route.sink, route.source));
    let mut runs: Vec<RouteRun> = Vec::new();
    for route in routes {
        let follows = runs.last().is_some_and(|run| {
            let next = |first: NetChannel| NetChannel {
                endpoint: first.endpoint,
                channel: first.channel.saturating_add(run.count.get()),
            };
            next(run.source) == route.source && next(run.sink) == route.sink
        });
        match runs.last_mut() {
            Some(run) if follows => run.count = run.count.saturating_add(1),
            _ => runs.push(RouteRun {
                source: route.source,
                sink: route.sink,
                count: NonZeroU16::MIN,
            }),
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(endpoint: u8, channel: u16) -> NetChannel {
        NetChannel {
            endpoint: EndpointKey([endpoint; 16]),
            channel,
        }
    }

    /// Consecutive routes collapse into one run, so the screen lists a
    /// stage box as "1–8 to 1–8" and removes it in one request; a gap or
    /// another source starts a new run.
    #[test]
    fn consecutive_routes_form_runs() {
        let route = |source, sink| NetRoute { source, sink };
        let routes = [
            route(channel(1, 2), channel(9, 2)),
            route(channel(1, 0), channel(9, 0)),
            route(channel(1, 1), channel(9, 1)),
            route(channel(1, 3), channel(9, 4)),
            route(channel(2, 0), channel(9, 5)),
        ];
        let found = runs(routes.iter());
        let count = |n| NonZeroU16::new(n).expect("non-zero");
        assert_eq!(
            found,
            vec![
                RouteRun {
                    source: channel(1, 0),
                    sink: channel(9, 0),
                    count: count(3),
                },
                RouteRun {
                    source: channel(1, 3),
                    sink: channel(9, 4),
                    count: count(1),
                },
                RouteRun {
                    source: channel(2, 0),
                    sink: channel(9, 5),
                    count: count(1),
                },
            ]
        );
    }
}
