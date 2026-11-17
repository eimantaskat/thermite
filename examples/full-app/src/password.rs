// ANCHOR: password
use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{Error, PasswordHasher, PasswordVerifier};
use tokio::task;

use crate::error::AppError;

// hashing takes tens of milliseconds of CPU on purpose, so it runs off the threads serving requests
pub async fn hash(password: String) -> Result<String, AppError> {
    let hash = task::spawn_blocking(move || {
        Argon2::default()
            .hash_password(password.as_bytes())
            .map(|hash| hash.to_string())
    })
    .await??;
    Ok(hash)
}

pub async fn verify(password: String, hash: String) -> Result<bool, AppError> {
    let verified = task::spawn_blocking(move || {
        let hash = PasswordHash::new(&hash).map_err(|_| Error::EncodingInvalid)?;
        match Argon2::default().verify_password(password.as_bytes(), &hash) {
            Ok(()) => Ok(true),
            Err(Error::PasswordInvalid) => Ok(false),
            Err(error) => Err(error),
        }
    })
    .await??;
    Ok(verified)
}
// ANCHOR_END: password

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn verifies_only_the_password_it_hashed() -> Result<(), AppError> {
        let hash = hash("correct horse".to_owned()).await?;

        assert!(hash.starts_with("$argon2id$"));
        assert!(verify("correct horse".to_owned(), hash.clone()).await?);
        assert!(!verify("battery staple".to_owned(), hash).await?);
        Ok(())
    }

    #[tokio::test]
    async fn fails_on_a_stored_hash_it_cannot_read() {
        let verified = verify("correct horse".to_owned(), "plain text".to_owned()).await;

        assert!(matches!(
            verified,
            Err(AppError::PasswordHash(Error::EncodingInvalid))
        ));
    }
}
