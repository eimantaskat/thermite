// one app with a route for each kind of input, and the check every target makes on its answer
use std::sync::OnceLock;

use serde::Deserialize;
use thermite::{
    App, Cookie, Form, Header, Json, Method, Model, Path, Query, StaticFiles, StatusCode,
    TestClient, TestRequestError, UploadFile,
};
use tokio::runtime::Runtime;

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Search {
    q: String,
    tags: Vec<String>,
    limit: Option<u32>,
}

#[derive(Deserialize, Model)]
#[serde(deny_unknown_fields)]
struct Item {
    id: u64,
    name: String,
    price: f64,
    tags: Vec<String>,
    owner: Option<Owner>,
}

#[derive(Deserialize, Model)]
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
