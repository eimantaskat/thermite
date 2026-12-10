use serde::Serialize;
use thermite::Model;

#[derive(Serialize, Model)]
pub struct Message {
    message: String,
}

impl Message {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}
