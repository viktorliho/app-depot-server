use app_depot_infrastructure::{auth, lock_production, open_catalog};
use std::{
    fs::OpenOptions,
    io::Read,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};

pub async fn run(
    root: &Path,
    username: &str,
    password_file: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    if !root.join("db/catalog.sqlite").is_file() {
        return Err("existing production catalog required".into());
    }
    let lock = lock_production(root)?;
    let pool = open_catalog(&lock).await?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(password_file)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 {
        return Err("password file must be an owner-only regular file".into());
    }
    let mut bytes = Vec::new();
    file.take(1026).read_to_end(&mut bytes)?;
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    let pass = std::str::from_utf8(&bytes)?;
    let hash = auth::password_hash(pass).await?;
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let id:String=sqlx::query_scalar("SELECT id FROM users WHERE (username_key=? OR (username_key IS NULL AND username=?)) AND server_admin AND status!='deleted'").bind(auth::canonical_login(username)).bind(username).fetch_optional(&mut *tx).await?.ok_or("administrator not found")?;
    sqlx::query("UPDATE users SET password_hash=?,status='active',modified_at=unixepoch(),etag_version=etag_version+1 WHERE id=?").bind(hash).bind(&id).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO security_events(event,subject) VALUES('administrator_recovery',?)")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}
