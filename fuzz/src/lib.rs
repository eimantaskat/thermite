// one app with a route for each kind of input, and the check every target makes on its answer
use std::collections::BTreeMap;
use std::fmt::Debug;
use std::sync::OnceLock;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use thermite::{
    App, Cookie, Form, Header, Json, Method, Model, Path, Query, StaticFiles, StatusCode,
    TestClient, TestRequestError, ToSchema, UploadFile,
};
use thermite_core::{deserialize_checked, fuzzing};
use tokio::runtime::Runtime;

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Search {
    q: String,
    tags: Vec<String>,
    limit: Option<u32>,
}

#[derive(Debug, PartialEq, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Item {
    id: u64,
    name: String,
    price: f64,
    tags: Vec<String>,
    owner: Option<Owner>,
    meta: Option<serde_json::Value>,
}

#[derive(Debug, PartialEq, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Owner {
    name: String,
    admin: bool,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Ids {
    id: u64,
    name: String,
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct Tokens {
    x_token: String,
    x_tags: Vec<String>,
}

#[derive(Deserialize, Model)]
#[model(unknown_fields = "ignore")]
struct Session {
    session: String,
    theme: Option<String>,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Signup {
    name: String,
    age: u32,
    tags: Vec<String>,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Upload {
    name: String,
    file: UploadFile,
    #[model(default)]
    others: Vec<UploadFile>,
}

#[derive(Debug, PartialEq, Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Listing {
    #[model(min_length = 1, max_length = 8)]
    title: String,
    #[model(ge = 0, lt = 1000, multiple_of = 5)]
    stock: i64,
    #[model(gt = 0.0, le = 1_000_000.0)]
    price: f64,
    #[model(max_length = 3)]
    tags: Vec<String>,
    kind: Kind,
    labels: BTreeMap<String, u8>,
    note: Option<String>,
    details: serde_json::Value,
}

#[derive(Debug, PartialEq, Deserialize, Model)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Tool,
    Part,
}

struct Fuzzed {
    runtime: Runtime,
    client: TestClient,
}

fn app() -> App {
    let files = StaticFiles::new(concat!(env!("CARGO_MANIFEST_DIR"), "/files"));
    App::new()
        .get("/query", |Query(search): Query<Search>| async move {
            format!("{} {} {:?}", search.q, search.tags.len(), search.limit)
        })
        .and_then(|app| {
            app.get("/items/{id}/{name}", |Path(ids): Path<Ids>| async move {
                format!("{} {}", ids.id, ids.name)
            })
        })
        .and_then(|app| {
            app.get(
                "/headers",
                |Header(tokens): Header<Tokens>, Cookie(session): Cookie<Session>| async move {
                    format!(
                        "{} {} {} {:?}",
                        tokens.x_token,
                        tokens.x_tags.len(),
                        session.session,
                        session.theme
                    )
                },
            )
        })
        .and_then(|app| {
            app.post("/form", |Form(signup): Form<Signup>| async move {
                format!("{} {} {}", signup.name, signup.age, signup.tags.len())
            })
        })
        .and_then(|app| {
            app.post("/upload", |Form(upload): Form<Upload>| async move {
                format!(
                    "{} {} {}",
                    upload.name,
                    upload.file.size(),
                    upload.others.len()
                )
            })
        })
        .and_then(|app| {
            app.post("/json", |Json(item): Json<Item>| async move {
                format!(
                    "{} {} {} {}",
                    item.id,
                    item.name,
                    item.price,
                    item.tags.len()
                ) + &item.owner.map_or(String::new(), |owner| {
                    format!(" {} {}", owner.name, owner.admin)
                })
            })
        })
        .and_then(|app| app.mount("/files", files))
        .expect("the fuzzed app is valid")
}

fn fuzzed() -> &'static Fuzzed {
    static FUZZED: OnceLock<Fuzzed> = OnceLock::new();
    FUZZED.get_or_init(|| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        let client = runtime
            .block_on(TestClient::start(app()))
            .expect("the app starts");
        Fuzzed { runtime, client }
    })
}

/// Parses a JSON body as a route does, outside any request, and checks the parsers and the body decoder against each other.
///
/// # Panics
///
/// When the core's parser and `serde_json` disagree on anything but a repeated key, when its two
/// parsers disagree, or when the decoder reads a value that validation refuses or reads
/// differently, which is how the fuzzer learns of a failing input.
pub fn check_json(body: &[u8]) {
    let parsed = fuzzing::parse_json(body);
    match (&parsed, serde_json::from_slice::<serde_json::Value>(body)) {
        (Ok(parsed), Ok(read)) => assert!(read_alike(parsed, &read), "{parsed} and {read}"),
        // under `arbitrary_precision` serde_json reads a number past f64's range, which the core refuses as it does without it
        (Err(error), Ok(_)) => assert!(
            error.to_string().starts_with("duplicate key `")
                || (cfg!(feature = "arbitrary-precision")
                    && error.to_string().starts_with("number out of range")),
            "refused what serde_json reads: {error}"
        ),
        (Ok(parsed), Err(error)) => panic!("read {parsed} where serde_json fails: {error}"),
        (Err(_), Err(_)) => {}
    }
    // under `arbitrary_precision` the one pass reads numbers as maps, which is why it isn't used then
    if !cfg!(feature = "arbitrary-precision") {
        match (
            fuzzing::parse_json_in_one_pass(body),
            fuzzing::parse_json_in_two_passes(body),
        ) {
            (Ok(built), Ok(read)) => assert_eq!(built, read),
            (Err(built), Err(read)) => assert_eq!(built.to_string(), read.to_string()),
            (built, read) => panic!("the parsers disagree: {built:?} and {read:?}"),
        }
    }
    check_decoder::<Item>(body);
    check_decoder::<Listing>(body);
}

// under `arbitrary_precision` serde_json keeps each number's text, which the core reads as serde_json does without it
fn read_alike(parsed: &serde_json::Value, read: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (parsed, read) {
        (Value::Number(parsed), Value::Number(read))
            if cfg!(feature = "arbitrary-precision") && !(parsed.is_i64() || parsed.is_u64()) =>
        {
            parsed.as_f64().map(f64::to_bits)
                == serde_json::from_str::<f64>(&read.to_string())
                    .ok()
                    .map(f64::to_bits)
        }
        (Value::Array(parsed), Value::Array(read)) => {
            parsed.len() == read.len()
                && parsed
                    .iter()
                    .zip(read)
                    .all(|(parsed, read)| read_alike(parsed, read))
        }
        (Value::Object(parsed), Value::Object(read)) => {
            parsed.len() == read.len()
                && parsed
                    .iter()
                    .zip(read)
                    .all(|((key, parsed), (read_key, read))| {
                        key == read_key && read_alike(parsed, read)
                    })
        }
        (parsed, read) => parsed == read,
    }
}

// what the decoder reads, validation accepts and the handler reads alike
fn check_decoder<T: ToSchema + DeserializeOwned + PartialEq + Debug>(body: &[u8]) {
    let schema = T::schema();
    let validated = fuzzing::validate_json(&schema, body)
        .map(|value| serde_json::from_value::<T>(value.clone()).map_err(|error| (value, error)));
    // under `arbitrary_precision` the core validates every body and never decodes one
    let decoded =
        deserialize_checked::<T>(&schema, body).filter(|_| !cfg!(feature = "arbitrary-precision"));
    match (decoded, validated) {
        (_, Some(Err((value, error)))) => panic!("validated {value} the model can't read: {error}"),
        (Some(decoded), None) => panic!("decoded {decoded:?}, which validation refuses"),
        (Some(decoded), Some(Ok(validated))) => assert_eq!(decoded, validated),
        (None, _) => {}
    }
}

/// Sends a request and checks the answer: whatever the input, it is never a 500, a body that fails or a redirect loop.
///
/// A request the test client itself cannot build, such as one with a header value holding a
/// newline, never reaches the app and is skipped.
///
/// # Panics
///
/// On any of those, which is how the fuzzer learns of a failing input.
pub fn send(method: Method, target: &str, headers: &[(&str, &[u8])], body: &[u8]) {
    if let Some((status, body)) = answer(method, target, headers, body) {
        assert_ne!(
            status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{target}: {body}"
        );
    }
}

fn answer(
    method: Method,
    target: &str,
    headers: &[(&str, &[u8])],
    body: &[u8],
) -> Option<(StatusCode, String)> {
    let Fuzzed { runtime, client } = fuzzed();
    let mut request = client.request(method, target).body(body.to_vec());
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = match runtime.block_on(request.send()) {
        Ok(response) => response,
        // an input the client can't turn into a request never reaches the app
        Err(TestRequestError::Http(_) | TestRequestError::MissingLeadingSlash { .. }) => {
            return None;
        }
        Err(error) => panic!("{target}: {error}"),
    };
    let text = String::from_utf8_lossy(response.body()).into_owned();
    Some((response.status(), text))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ITEM: &[u8] = br#"{"id": 1, "name": "anvil", "price": 3.5, "tags": [], "owner": {"name": "ada", "admin": true}}"#;
    const LISTING: &[u8] = br#"{"title": "anvil", "stock": 15, "price": 9.5, "tags": ["a"], "kind": "tool", "labels": {"x": 1}, "details": {"a": [1.5]}}"#;

    // a model the decoder never read would leave the check of what it reads with nothing to compare
    #[test]
    fn each_model_is_decoded_and_validated_from_a_valid_body() {
        assert!(deserialize_checked::<Item>(&Item::schema(), ITEM).is_some());
        assert!(fuzzing::validate_json(&Item::schema(), ITEM).is_some());
        assert!(deserialize_checked::<Listing>(&Listing::schema(), LISTING).is_some());
        assert!(fuzzing::validate_json(&Listing::schema(), LISTING).is_some());
    }

    #[test]
    fn checks_valid_invalid_and_repeated_bodies() {
        for body in [
            ITEM,
            LISTING,
            br#"{"title": "", "stock": 3}"#,
            br#"{"a": 1, "a": 2}"#,
            b"[1, 2.5e3, -0, null, true]",
            b"-0",
            b"[1e400, 1.7976931348623158e308]",
            b"{",
        ] {
            check_json(body);
        }
    }

    // a target whose route answered only 404 or 422 would fuzz nothing past the router
    #[test]
    fn each_route_answers_a_valid_request() {
        let form = [("content-type", &b"application/x-www-form-urlencoded"[..])];
        let multipart = [("content-type", &b"multipart/form-data; boundary=fuzz"[..])];
        let json = [("content-type", &b"application/json"[..])];
        let upload = b"--fuzz\r\ncontent-disposition: form-data; name=\"name\"\r\n\r\nada\r\n\
            --fuzz\r\ncontent-disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\n\r\nhi\r\n\
            --fuzz--\r\n";
        let answers = [
            answer(Method::GET, "/query?q=a&tags=b&limit=3", &[], b""),
            answer(Method::GET, "/items/7/anvil", &[], b""),
            answer(
                Method::GET,
                "/headers",
                &[
                    ("x-token", b"t"),
                    ("x-tags", b"a"),
                    ("cookie", b"session=s"),
                ],
                b"",
            ),
            answer(Method::POST, "/form", &form, b"name=ada&age=36&tags=a"),
            answer(Method::POST, "/upload", &multipart, upload),
            answer(
                Method::POST,
                "/json",
                &json,
                br#"{"id": 1, "name": "anvil", "price": 3.5, "tags": []}"#,
            ),
            answer(
                Method::GET,
                "/files/digits.txt",
                &[("range", b"bytes=0-3")],
                b"",
            ),
        ];

        let statuses: Vec<_> = answers
            .iter()
            .map(|answer| answer.as_ref().map(|(status, _)| *status))
            .collect();
        assert_eq!(
            statuses,
            [
                Some(StatusCode::OK),
                Some(StatusCode::OK),
                Some(StatusCode::OK),
                Some(StatusCode::OK),
                Some(StatusCode::OK),
                Some(StatusCode::OK),
                Some(StatusCode::PARTIAL_CONTENT),
            ],
            "{answers:?}"
        );
    }
}
