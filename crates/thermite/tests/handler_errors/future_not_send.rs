use std::sync::Mutex;
use std::time::Duration;

use thermite::App;

static VISITS: Mutex<u64> = Mutex::new(0);

async fn visit() -> String {
    let Ok(mut count) = VISITS.lock() else {
        return "busy".to_owned();
    };
    *count += 1;
    tokio::time::sleep(Duration::from_millis(1)).await;
    count.to_string()
}

fn main() {
    let _ = App::new().get("/visit", visit);
}
