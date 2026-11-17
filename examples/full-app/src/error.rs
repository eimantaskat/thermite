use thermite::{HttpError, IntoResponse, Response, StatusCode};
use tokio::task::JoinError;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error(transparent)]
    Http(#[from] HttpError),
    #[error("a database query failed: {0}")]
    Database(#[from] sqlx::Error),
    #[error("password hashing failed: {0}")]
    PasswordHash(#[from] argon2::password_hash::Error),
    #[error("no random bytes for a token: {0}")]
    Random(#[from] getrandom::Error),
    #[error("a blocking task did not finish")]
    Blocking(#[from] JoinError),
}

impl AppError {
    pub fn not_found(what: &str) -> Self {
        Self::Http(HttpError::new(
            StatusCode::NOT_FOUND,
            format!("{what} not found"),
        ))
    }

    pub fn bad_request(detail: impl Into<String>) -> Self {
        Self::Http(HttpError::new(StatusCode::BAD_REQUEST, detail.into()))
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        match self {
            Self::Http(error) => error.into_response(),
            // the client learns nothing of the cause, which goes to the log instead
            error => {
                tracing::error!(error = &error as &dyn std::error::Error, "request failed");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn answers_a_plain_500_without_the_cause() -> Result<(), Box<dyn std::error::Error>> {
        let response = AppError::Database(sqlx::Error::PoolClosed).into_response();

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            response.into_body().into_bytes().await?,
            "Internal Server Error"
        );
        Ok(())
    }
}
