use std::sync::OnceLock;

use bytes::Bytes;
use http::header::{CACHE_CONTROL, CONTENT_TYPE, ETAG, X_CONTENT_TYPE_OPTIONS};
use http::{HeaderMap, HeaderValue, StatusCode};

use crate::body::Body;
use crate::handler::Response;
use crate::response::matches_if_none_match;

const JAVASCRIPT: &str = "text/javascript; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const TEXT: &str = "text/plain; charset=utf-8";

// a hashed name changes with the bytes, so a browser may keep the file for a year without asking
const IMMUTABLE: &str = "public, max-age=31536000, immutable";
// the license files keep the names the bundles refer to, so a browser asks again each time
const REVALIDATE: &str = "no-cache";

/// A file a docs page loads, built into the crate.
#[derive(Debug)]
pub(super) struct Asset {
    name: &'static str,
    bytes: &'static [u8],
    content_type: &'static str,
    naming: Naming,
    hash: OnceLock<u64>,
}

// a hashed file's name is its stem, the hash going before its extension
#[derive(Debug, Clone, Copy)]
enum Naming {
    Hashed { extension: &'static str },
    AsIs,
}

impl Asset {
    const fn new(
        name: &'static str,
        bytes: &'static [u8],
        content_type: &'static str,
        naming: Naming,
    ) -> Self {
        Self {
            name,
            bytes,
            content_type,
            naming,
            hash: OnceLock::new(),
        }
    }

    // read once per process, since the bytes never change
    fn hash(&self) -> u64 {
        *self.hash.get_or_init(|| fnv1a(self.bytes))
    }

    /// The name the file is served under: `swagger-ui-bundle.<hash>.js` for a hashed one.
    pub(super) fn file_name(&self) -> String {
        match self.naming {
            Naming::AsIs => self.name.to_owned(),
            Naming::Hashed { extension } => {
                format!("{}.{:016x}.{extension}", self.name, self.hash())
            }
        }
    }

    fn etag(&self) -> String {
        format!("\"{:016x}\"", self.hash())
    }

    fn cache_control(&self) -> &'static str {
        match self.naming {
            Naming::Hashed { .. } => IMMUTABLE,
            Naming::AsIs => REVALIDATE,
        }
    }

    /// The file, or a 304 when the request's `If-None-Match` names it.
    pub(super) fn respond(&self, request_headers: &HeaderMap) -> Response {
        let etag = self.etag();
        let mut headers = HeaderMap::new();
        if let Ok(value) = HeaderValue::from_str(&etag) {
            headers.insert(ETAG, value);
        }
        headers.insert(
            CACHE_CONTROL,
            HeaderValue::from_static(self.cache_control()),
        );
        let mut response = if matches_if_none_match(request_headers, &etag) == Some(true) {
            let mut response = Response::new(Body::empty());
            *response.status_mut() = StatusCode::NOT_MODIFIED;
            response
        } else {
            headers.insert(CONTENT_TYPE, HeaderValue::from_static(self.content_type));
            headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
            Response::new(Body::from(Bytes::from_static(self.bytes)))
        };
        response.headers_mut().extend(headers);
        response
    }
}

// FNV-1a, which every build computes alike, so replicas of one app send the same ETag
fn fnv1a(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    bytes.iter().fold(OFFSET_BASIS, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(PRIME)
    })
}

pub(super) static SWAGGER_UI_CSS: Asset = Asset::new(
    "swagger-ui",
    include_bytes!("../../vendor/swagger-ui/swagger-ui.css"),
    CSS,
    Naming::Hashed { extension: "css" },
);
pub(super) static SWAGGER_UI_BUNDLE: Asset = Asset::new(
    "swagger-ui-bundle",
    include_bytes!("../../vendor/swagger-ui/swagger-ui-bundle.js"),
    JAVASCRIPT,
    Naming::Hashed { extension: "js" },
);
pub(super) static SWAGGER_UI_INIT: Asset = Asset::new(
    "swagger-ui-init",
    include_bytes!("swagger-ui-init.js"),
    JAVASCRIPT,
    Naming::Hashed { extension: "js" },
);
pub(super) static OAUTH2_REDIRECT: Asset = Asset::new(
    "oauth2-redirect",
    include_bytes!("../../vendor/swagger-ui/oauth2-redirect.js"),
    JAVASCRIPT,
    Naming::Hashed { extension: "js" },
);
pub(super) static REDOC_BUNDLE: Asset = Asset::new(
    "redoc.standalone",
    include_bytes!("../../vendor/redoc/redoc.standalone.js"),
    JAVASCRIPT,
    Naming::Hashed { extension: "js" },
);

static SWAGGER_UI_LICENSE: Asset = Asset::new(
    "LICENSE",
    include_bytes!("../../vendor/swagger-ui/LICENSE"),
    TEXT,
    Naming::AsIs,
);
static SWAGGER_UI_NOTICE: Asset = Asset::new(
    "NOTICE",
    include_bytes!("../../vendor/swagger-ui/NOTICE"),
    TEXT,
    Naming::AsIs,
);
static SWAGGER_UI_BUNDLE_LICENSES: Asset = Asset::new(
    "swagger-ui-bundle.js.LICENSE.txt",
    include_bytes!("../../vendor/swagger-ui/swagger-ui-bundle.js.LICENSE.txt"),
    TEXT,
    Naming::AsIs,
);
static REDOC_LICENSE: Asset = Asset::new(
    "LICENSE",
    include_bytes!("../../vendor/redoc/LICENSE"),
    TEXT,
    Naming::AsIs,
);
static REDOC_BUNDLE_LICENSES: Asset = Asset::new(
    "redoc.standalone.js.LICENSE.txt",
    include_bytes!("../../vendor/redoc/redoc.standalone.js.LICENSE.txt"),
    TEXT,
    Naming::AsIs,
);

/// The files served under Swagger UI's path: what its pages load, then the licenses.
pub(super) static SWAGGER_UI: [&Asset; 7] = [
    &SWAGGER_UI_CSS,
    &SWAGGER_UI_BUNDLE,
    &SWAGGER_UI_INIT,
    &OAUTH2_REDIRECT,
    &SWAGGER_UI_LICENSE,
    &SWAGGER_UI_NOTICE,
    &SWAGGER_UI_BUNDLE_LICENSES,
];

/// The files served under ReDoc's path: the bundle, then the licenses.
pub(super) static REDOC: [&Asset; 3] = [&REDOC_BUNDLE, &REDOC_LICENSE, &REDOC_BUNDLE_LICENSES];
