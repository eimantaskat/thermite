mod app;
mod background_tasks;
mod behind_a_proxy;
mod body_decoding;
mod contracts;
mod cors;
#[cfg(all(feature = "chrono", feature = "uuid"))]
mod dates_and_uuids;
mod dependencies;
mod dependency_cleanup;
mod dependency_overrides;
mod derive;
#[cfg(feature = "openapi")]
mod docs_metadata;
mod error_limits;
mod error_responses;
mod exceptions;
mod extractors;
mod field_constraints;
mod forms;
#[cfg(feature = "gzip")]
mod gzip;
#[cfg(feature = "rate-limit")]
mod handler_rate_limits;
mod input_limits;
#[cfg(feature = "multipart")]
mod large_uploads;
mod middleware;
mod multipart_feature;
#[cfg(feature = "openapi")]
mod openapi;
mod openapi_feature;
mod optional_extractors;
mod partial_updates;
mod password_fields;
#[cfg(feature = "rate-limit")]
mod rate_limits;
mod regex_feature;
mod repeated_values;
mod request_ids;
mod request_info;
mod response_classes;
mod response_parts;
mod responses;
mod route_attributes;
mod route_body_read_timeouts;
mod route_dependencies;
mod route_limits;
mod route_names;
mod routers;
mod schema_types;
mod security;
mod security_headers;
mod security_schemes;
mod security_scopes;
mod state;
#[cfg(feature = "static-files")]
mod static_files;
mod streaming;
mod support;
mod test_client;
mod test_client_cookies;
mod test_client_redirects;
mod test_client_settings;
#[cfg(feature = "time")]
mod time_dates;
mod unknown_fields;
mod unknown_fields_not_chosen;
#[cfg(feature = "multipart")]
mod uploads;
#[cfg(feature = "websocket")]
mod websocket_connection;
mod websocket_feature;
#[cfg(feature = "websocket")]
mod websocket_limits;
#[cfg(feature = "websocket")]
mod websocket_origins;
#[cfg(feature = "websocket")]
mod websockets;
