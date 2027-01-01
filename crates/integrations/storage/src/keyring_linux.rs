//! The first keyring on a Linux computer that has none.
//!
//! Logging in with a password makes one. Where the system logs in by itself there may be
//! none, and then nothing can be saved.

use duckify_domain::StorageError;
use secret_service::blocking::SecretService;
use secret_service::{EncryptionType, Error};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

/// Login waits for the answer, so not for ever. A later answer counts for the next save.
const ANSWER: Duration = Duration::from_secs(90);

/// Asks only once, also when the user says no.
static ASKED: AtomicBool = AtomicBool::new(false);

/// Makes the keyring that new secrets go to, if there is none. The system asks the user
/// for its password, as for any other program.
pub(crate) fn ensure() -> Result<(), StorageError> {
    let (done, answer) = mpsc::channel();
    std::thread::Builder::new()
        .name("duckify-keyring".into())
        .spawn(move || {
            let _ = done.send(create());
        })
        .map_err(|e| StorageError::SecretsUnavailable(e.to_string()))?;
    answer
        .recv_timeout(ANSWER)
        .map_err(|_| StorageError::SecretsUnavailable("no answer about a new keyring".into()))?
        .map_err(|e| StorageError::SecretsUnavailable(e.to_string()))
}

fn create() -> Result<(), Error> {
    let service = SecretService::connect(EncryptionType::Plain)?;
    let missing = match service.get_default_collection() {
        Ok(_) => false,
        Err(Error::NoResult) => true,
        Err(e) => return Err(e),
    };
    if !missing {
        return Ok(());
    }
    if ASKED.swap(true, Ordering::SeqCst) {
        return Err(Error::NoResult);
    }
    tracing::info!("no keyring yet, asking the system for one");
    service.create_collection("Default keyring", "default")?;
    tracing::info!("keyring made");
    Ok(())
}
