use std::borrow::Cow;
use std::sync::Arc;

use http::{Method, StatusCode};

use super::check::{Checked, Inputs, check_description};
use super::extract::{ReadBody, extract_arguments, read_query};
use super::table::Lookup;
use super::{Dispatch, Limits, Resolved, Router, parse_path};
use crate::connection::{Protocol, is_secure};
use crate::description::RouteDescription;
use crate::handler::Request;
use crate::handshake::refusal;
use crate::parse::InputLimits;
#[cfg(feature = "rate-limit")]
use crate::rate_limit::RateLimit;
use crate::request_body::ReadTimeout;
use crate::route_error::RouteError;
use crate::websocket::{
    BoxedWebSocketHandler, IntoWebSocketOrigins, LONGEST_TIMEOUT, SHORTEST_TIMEOUT,
    WebSocketHandler, WebSocketLimits, WebSocketOrigins, check_handshake,
};

impl Limits for WebSocketLimits {
    fn or(self, router: Self) -> Self {
        WebSocketLimits::or(self, router)
    }
}

pub(super) struct WebSocketRoute {
    inputs: Inputs,
    pub(super) input_limits: Resolved<InputLimits>,
    websocket_limits: Resolved<WebSocketLimits>,
    // the router's when the route has none of its own
    websocket_origins: Option<WebSocketOrigins>,
    #[cfg(feature = "rate-limit")]
    rate_limit: Option<RateLimit>,
    // the handler's future outlives the request once the connection is upgraded
    handler: Arc<dyn BoxedWebSocketHandler>,
}

impl Router {
    /// Sets the message size, pings and idle timeout of every WebSocket route.
    ///
    /// A route with [its own](RouteDescription::with_websocket_limits) limits keeps those, and
    /// takes the rest from these, whether it was added before or after.
    ///
    /// # Errors
    ///
    /// Returns [`RouteError::WebSocketTimeoutOutOfRange`] for a timeout of zero or over a year,
    /// leaving the router's limits as they were.
    pub fn set_websocket_limits(&mut self, limits: WebSocketLimits) -> Result<(), RouteError> {
        limits.check()?;
        self.websocket_limits = limits;
        for route in self.websockets.values_mut() {
            route.websocket_limits.resolve(limits);
        }
        Ok(())
    }

    /// Sets the pages a browser may open every WebSocket route from, the same origin by default.
    ///
    /// A route with [its own](RouteDescription::with_websocket_origins) origins keeps those,
    /// whether it was added before or after.
    ///
    /// # Errors
    ///
    /// Returns [`RouteError::InvalidWebSocketOrigin`], with no path, when `origins` is the error
    /// of building them, leaving the router's origins as they were.
    pub fn set_websocket_origins(
        &mut self,
        origins: impl IntoWebSocketOrigins,
    ) -> Result<(), RouteError> {
        self.websocket_origins = origins
            .into_websocket_origins()
            .map_err(|error| RouteError::InvalidWebSocketOrigin { path: None, error })?;
        Ok(())
    }

    /// Adds a WebSocket route answered by `handler`, whose parameters are read from the handshake.
    ///
    /// # Errors
    ///
    /// Returns a [`RouteError`] when the description is invalid, its method is not GET, it
    /// declares a body, a body limit or a body read timeout, a timeout of its
    /// [`WebSocketLimits`] is out of range, its [name](RouteDescription::with_name) is taken, or
    /// it matches the same handshakes as a WebSocket route already added.
    pub fn websocket(
        &mut self,
        mut description: RouteDescription,
        handler: impl WebSocketHandler,
    ) -> Result<(), RouteError> {
        let pattern = parse_path(&description)?;
        let path = description.path().to_owned();
        let named = self.check_name(description.name(), &pattern, Protocol::WebSocket)?;
        if description.method() != Method::GET {
            return Err(RouteError::WebSocketMethod {
                method: description.method().clone(),
                path,
            });
        }
        if description.body_limit().is_some() {
            return Err(RouteError::WebSocketBodyLimit { path });
        }
        if description.body_read_timeout() != ReadTimeout::Server {
            return Err(RouteError::WebSocketBodyReadTimeout { path });
        }
        let input_limits = Resolved::new(description.input_limits(), self.limits);
        let websocket_limits = Resolved::new(
            description.websocket_limits().unwrap_or_default(),
            self.websocket_limits,
        );
        check_websocket_limits(&websocket_limits.resolved, Some(&path))?;
        let websocket_origins =
            description
                .take_websocket_origins()
                .transpose()
                .map_err(|error| RouteError::InvalidWebSocketOrigin {
                    path: Some(path.clone()),
                    error,
                })?;
        #[cfg(feature = "rate-limit")]
        let rate_limit = description.rate_limit().cloned();
        let Checked { inputs, .. } = check_description(description, &pattern)?;
        if inputs.body.is_some() {
            return Err(RouteError::WebSocketBody { path });
        }
        self.websockets.insert(
            Method::GET,
            pattern,
            WebSocketRoute {
                inputs,
                input_limits,
                websocket_limits,
                websocket_origins,
                #[cfg(feature = "rate-limit")]
                rate_limit,
                handler: Arc::new(handler),
            },
        )?;
        self.push_name(named);
        Ok(())
    }

    // whatever keeps a routed WebSocket from being accepted answers 403, but for its rate limit's 429
    pub(super) fn dispatch_websocket(
        &self,
        request: &Request,
        segments: &[Cow<'_, str>],
    ) -> Dispatch<'_> {
        let key = match check_handshake(request) {
            Ok(key) => key,
            Err(invalid) => return Dispatch::Respond(invalid.into_response()),
        };
        match self.websockets.lookup(request.method(), segments) {
            Lookup::Found {
                value: route,
                parameters,
            } => {
                #[cfg(feature = "rate-limit")]
                if let Some(refusal) = route
                    .rate_limit
                    .as_ref()
                    .and_then(|limit| limit.refusal(request))
                {
                    return Dispatch::Respond(refusal);
                }
                let origins = route
                    .websocket_origins
                    .as_ref()
                    .unwrap_or(&self.websocket_origins);
                if let Err(status) = origins.check(request.headers(), is_secure(request)) {
                    return Dispatch::Respond(refusal(status));
                }
                let limits = &route.input_limits.resolved;
                let arguments = read_query(&route.inputs, request, limits)
                    .ok()
                    .and_then(|query| {
                        extract_arguments(
                            &route.inputs,
                            &parameters,
                            &query,
                            request,
                            ReadBody::default(),
                            limits,
                        )
                        .ok()
                    });
                match arguments {
                    Some(arguments) => Dispatch::WebSocket(
                        &route.handler,
                        arguments,
                        key,
                        &route.websocket_limits.resolved,
                    ),
                    // a refusal before accepting answers 403, since there is no connection to close with 1008
                    None => Dispatch::Respond(refusal(StatusCode::FORBIDDEN)),
                }
            }
            Lookup::MethodNotAllowed { .. } | Lookup::NotFound => {
                Dispatch::Respond(refusal(StatusCode::FORBIDDEN))
            }
        }
    }
}

impl WebSocketLimits {
    /// Checks the limits as a route, router or app does when it is given them, for a front-end that holds them before then.
    ///
    /// # Errors
    ///
    /// Returns [`RouteError::WebSocketTimeoutOutOfRange`], with no path, for a timeout of zero
    /// or over a year.
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use thermite_core::WebSocketLimits;
    ///
    /// assert!(WebSocketLimits::default().check().is_ok());
    /// assert!(WebSocketLimits::default().with_ping_interval(Duration::ZERO).check().is_err());
    /// ```
    pub fn check(&self) -> Result<(), RouteError> {
        check_websocket_limits(self, None)
    }
}

fn check_websocket_limits(limits: &WebSocketLimits, path: Option<&str>) -> Result<(), RouteError> {
    match limits.out_of_range() {
        None => Ok(()),
        Some((setting, timeout)) => Err(RouteError::WebSocketTimeoutOutOfRange {
            path: path.map(str::to_owned),
            setting,
            timeout,
            shortest: SHORTEST_TIMEOUT,
            longest: LONGEST_TIMEOUT,
        }),
    }
}

// an HTTP route takes none of what only a WebSocket route has
pub(super) fn refuse_websocket_settings(description: &RouteDescription) -> Result<(), RouteError> {
    if description.websocket_limits().is_some() {
        return Err(RouteError::WebSocketLimitsOnHttpRoute {
            method: description.method().clone(),
            path: description.path().to_owned(),
        });
    }
    if description.has_websocket_origins() {
        return Err(RouteError::WebSocketOriginsOnHttpRoute {
            method: description.method().clone(),
            path: description.path().to_owned(),
        });
    }
    Ok(())
}
