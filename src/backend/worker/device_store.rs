//! The device store: the linked device's identity and Signal keys, kept in a
//! SQLCipher database whose key lives in the OS keyring.
//!
//! The protocol library owns the device schema and all message-secret access.
//! Its new migration drops an unused column that 0.14 still writes. Retain that
//! column after migration, without reading or rewriting any stored secrets.

use std::{path::Path, sync::Arc};

use anyhow::{Context, Result};
use diesel::{connection::SimpleConnection, sqlite::SqliteConnection};
use whatsapp_rust::store::{SqliteDatabase, SqliteDatabaseConfig, SqliteStore};
use zeroize::Zeroizing;

use crate::archive::DatabaseKind;

type Key = Arc<Zeroizing<[u8; 32]>>;

pub(super) async fn open(path: &Path) -> Result<SqliteStore> {
    open_keyed_by(path, session_key).await
}

#[cfg(not(test))]
fn session_key(path: &Path) -> Result<Zeroizing<[u8; 32]>> {
    crate::archive::database_key(DatabaseKind::Session, path)
}

/// Worker tests that unlink start the store again; they must never reach
/// the real keyring.
#[cfg(test)]
fn session_key(path: &Path) -> Result<Zeroizing<[u8; 32]>> {
    static KEYRING: std::sync::OnceLock<Arc<keyring_core::mock::Store>> =
        std::sync::OnceLock::new();
    let keyring = KEYRING.get_or_init(|| keyring_core::mock::Store::new().expect("mock keyring"));
    crate::archive::key_in(DatabaseKind::Session, path, &**keyring)
}

/// What the linking screen says when the store cannot open. Every failure
/// stops linking here: a fresh store would unlink this computer.
pub(super) fn failure(error: &anyhow::Error) -> String {
    format!("Could not open the device store: {error:#}")
}

async fn open_keyed_by(
    path: &Path,
    key: impl FnOnce(&Path) -> Result<Zeroizing<[u8; 32]>> + Send + 'static,
) -> Result<SqliteStore> {
    let owned = path.to_owned();
    let key = tokio::task::spawn_blocking(move || key(&owned).map(Arc::new))
        .await
        .context("Device store key task failed")??;
    open_with_key(path, key).await
}

async fn open_with_key(path: &Path, key: Key) -> Result<SqliteStore> {
    let prepared = path.to_owned();
    let prepare_key = Arc::clone(&key);
    tokio::task::spawn_blocking(move || {
        crate::archive::open_database(DatabaseKind::Session, &prepared, &prepare_key).map(drop)
    })
    .await
    .context("Device store encryption task failed")??;
    let config = SqliteDatabaseConfig::default().with_connection_init(keying(Arc::clone(&key)));
    let store = SqliteDatabase::open(&path.to_string_lossy(), config)
        .await
        .map(|database| database.store(1));
    let path = path.to_owned();
    // Also repair after a later migration fails, before returning its error.
    tokio::task::spawn_blocking(move || preserve_legacy_column(&path, &key))
        .await
        .context("Device store compatibility task failed")??;
    store.context("The protocol library could not open the device store")
}

/// Keys each of the library's pooled connections before it reads anything.
/// The key stays in memory: the library opens connections long after the
/// keyring was asked, and asking it again could prompt.
fn keying(
    key: Key,
) -> impl Fn(&mut SqliteConnection) -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>>
+ Send
+ Sync
+ 'static {
    move |connection| {
        connection.batch_execute(&crate::archive::key_pragma(&key))?;
        // PRAGMA key alone does not verify a key; a page read does.
        connection
            .batch_execute("SELECT count(*) FROM sqlite_master; PRAGMA temp_store = MEMORY;")?;
        Ok(())
    }
}

fn preserve_legacy_column(path: &Path, key: &[u8; 32]) -> Result<()> {
    if !path.try_exists()? {
        return Ok(());
    }
    let mut connection = crate::archive::keyed(DatabaseKind::Session, path, key)?;
    connection.busy_timeout(std::time::Duration::from_secs(5))?;
    let transaction =
        connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let columns = transaction
        .prepare("PRAGMA table_info(msg_secrets)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !columns.is_empty() && !columns.iter().any(|column| column == "created_at") {
        transaction.execute_batch(
            "ALTER TABLE msg_secrets ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0",
        )?;
    }
    transaction.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use keyring_core::api::CredentialStoreApi;
    use rusqlite::Connection;
    use whatsapp_rust::store::traits::DeviceStore;

    const HEADER: &[u8; 16] = b"SQLite format 3\0";

    fn key(byte: u8) -> Key {
        Arc::new(Zeroizing::new([byte; 32]))
    }

    fn insert_secret(connection: &Connection, marker: &str) {
        // This is the column set used by the old library. All values are fixtures.
        connection
            .execute(
                "INSERT INTO msg_secrets (chat, sender, msg_id, secret, device_id, created_at, message_ts, expires_at)
                 VALUES (?1, 'fixture', 'fixture', x'00', 1, 1, 1, 9223372036854775807)",
                [marker],
            )
            .unwrap();
    }

    fn secrets(connection: &Connection) -> i64 {
        connection
            .query_row("SELECT COUNT(*) FROM msg_secrets", [], |row| row.get(0))
            .unwrap()
    }

    fn contains(path: &Path, marker: &str) -> bool {
        std::fs::read(path)
            .map(|bytes| {
                bytes
                    .windows(marker.len())
                    .any(|window| window == marker.as_bytes())
            })
            .unwrap_or(false)
    }

    fn session_entry(store: &keyring_core::mock::Store, path: &Path) -> keyring_core::Entry {
        store
            .build(
                "io.github.siddnikh.blazefast",
                &crate::archive::key_identity(DatabaseKind::Session, path).unwrap(),
                None,
            )
            .unwrap()
    }

    #[tokio::test]
    async fn library_migration_keeps_legacy_writes_working() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("session.db");
        let store = open_with_key(&path, key(3)).await.unwrap();
        let connection = crate::archive::keyed(DatabaseKind::Session, &path, &[3; 32]).unwrap();
        insert_secret(&connection, "fixture");
        drop(connection);
        drop(store);
        let _store = open_with_key(&path, key(3)).await.unwrap();
        let connection = crate::archive::keyed(DatabaseKind::Session, &path, &[3; 32]).unwrap();
        assert_eq!(secrets(&connection), 1);
    }

    #[tokio::test]
    async fn the_legacy_column_comes_back_on_an_encrypted_store() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("session.db");
        drop(open_with_key(&path, key(4)).await.unwrap());
        let connection = crate::archive::keyed(DatabaseKind::Session, &path, &[4; 32]).unwrap();
        connection
            .execute_batch("ALTER TABLE msg_secrets DROP COLUMN created_at")
            .unwrap();
        drop(connection);
        preserve_legacy_column(&path, &[4; 32]).unwrap();
        let connection = crate::archive::keyed(DatabaseKind::Session, &path, &[4; 32]).unwrap();
        insert_secret(&connection, "fixture");
        assert_eq!(secrets(&connection), 1);
    }

    #[tokio::test]
    async fn a_new_session_is_created_encrypted() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("session.db");
        let store = open_with_key(&path, key(5)).await.unwrap();
        store.create().await.unwrap();
        assert!(store.load().await.unwrap().is_some());
        let connection = crate::archive::keyed(DatabaseKind::Session, &path, &[5; 32]).unwrap();
        insert_secret(&connection, "private session marker");
        drop(connection);
        let header = &std::fs::read(&path).unwrap()[..16];
        assert_ne!(header, HEADER);
        for file in [path.clone(), path.with_extension("db-wal")] {
            assert!(!contains(&file, "private session marker"), "{file:?}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert!(
            Connection::open(&path)
                .unwrap()
                .query_row("SELECT count(*) FROM sqlite_master", [], |row| row
                    .get::<_, i64>(0))
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_plaintext_session_with_its_log_migrates_with_the_device_intact() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("session.db");
        let plain = SqliteStore::open(&path.to_string_lossy()).await.unwrap();
        plain.create().await.unwrap();
        let before = plain.load().await.unwrap().unwrap();
        drop(plain);
        let source = Connection::open(&path).unwrap();
        source
            .execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")
            .unwrap();
        // As the compatibility repair leaves it, whether or not the library
        // dropped the column.
        let _ = source.execute_batch(
            "ALTER TABLE msg_secrets ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0",
        );
        insert_secret(&source, "committed in the log");
        // Leave the committed log on disk as after an interrupted old process.
        source
            .set_db_config(
                rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                true,
            )
            .unwrap();
        drop(source);
        assert!(contains(
            &path.with_extension("db-wal"),
            "committed in the log"
        ));
        std::fs::write(path.with_extension("db.encrypting"), b"interrupted export").unwrap();

        let store = open_with_key(&path, key(6)).await.unwrap();
        let after = store.load().await.unwrap().expect("the linked device");
        assert_eq!(after.registration_id, before.registration_id);
        assert_eq!(after.adv_secret_key, before.adv_secret_key);
        assert_eq!(
            after.signed_pre_key_signature,
            before.signed_pre_key_signature
        );
        let connection = crate::archive::keyed(DatabaseKind::Session, &path, &[6; 32]).unwrap();
        assert_eq!(secrets(&connection), 1);
        drop(connection);
        drop(store);
        assert_ne!(&std::fs::read(&path).unwrap()[..16], HEADER);
        assert!(!path.with_extension("db.encrypting").exists());
        for file in [path.clone(), path.with_extension("db-wal")] {
            assert!(!contains(&file, "committed in the log"), "{file:?}");
        }
    }

    #[tokio::test]
    async fn a_leftover_staging_file_beside_an_encrypted_session_is_discarded() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("session.db");
        drop(open_with_key(&path, key(7)).await.unwrap());
        std::fs::write(path.with_extension("db.encrypting"), b"interrupted export").unwrap();
        drop(open_with_key(&path, key(7)).await.unwrap());
        assert!(!path.with_extension("db.encrypting").exists());
    }

    #[tokio::test]
    async fn a_wrong_missing_or_locked_key_changes_nothing_and_never_starts_over() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("session.db");
        let keyring = keyring_core::mock::Store::new().unwrap();
        let by_mock = |keyring: &Arc<keyring_core::mock::Store>| {
            let keyring = Arc::clone(keyring);
            move |path: &Path| crate::archive::key_in(DatabaseKind::Session, path, &*keyring)
        };
        let store = open_keyed_by(&path, by_mock(&keyring)).await.unwrap();
        store.create().await.unwrap();
        drop(store);
        let original = std::fs::read(&path).unwrap();
        let unchanged = || {
            assert_eq!(std::fs::read(&path).unwrap(), original);
            assert!(!path.with_extension("db.encrypting").exists());
        };
        let mut failures = Vec::new();

        failures.push(open_with_key(&path, key(9)).await.err().expect("a failure"));
        unchanged();

        let entry = session_entry(&keyring, &path);
        let saved = entry.get_secret().unwrap();
        entry.delete_credential().unwrap();
        failures.push(
            open_keyed_by(&path, by_mock(&keyring))
                .await
                .err()
                .expect("a failure"),
        );
        assert!(matches!(
            entry.get_secret(),
            Err(keyring_core::Error::NoEntry)
        ));
        unchanged();

        entry.set_secret(&[1; 12]).unwrap();
        failures.push(
            open_keyed_by(&path, by_mock(&keyring))
                .await
                .err()
                .expect("a failure"),
        );
        assert_eq!(entry.get_secret().unwrap(), [1; 12]);
        unchanged();

        entry.set_secret(&saved).unwrap();
        entry
            .as_any()
            .downcast_ref::<keyring_core::mock::Cred>()
            .unwrap()
            .set_error(keyring_core::Error::PlatformFailure(Box::new(
                std::io::Error::other("locked"),
            )));
        failures.push(
            open_keyed_by(&path, by_mock(&keyring))
                .await
                .err()
                .expect("a failure"),
        );
        unchanged();

        for error in &failures {
            let message = failure(error);
            assert!(
                !crate::ui::login::archive_key_lost(&message),
                "offers to start over: {message}"
            );
        }
        assert!(failure(&failures[1]).contains("no longer holds its key"));
        assert!(failure(&failures[3]).contains("Unlock your OS keyring"));

        let store = open_keyed_by(&path, by_mock(&keyring)).await.unwrap();
        assert!(store.load().await.unwrap().is_some(), "the device survived");
    }
}
