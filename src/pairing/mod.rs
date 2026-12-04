mod protocol;
pub mod store;

use crate::config::PairOptions;
use anyhow::{Context, Result};
use serde_json::json;
use std::path::Path;
use store::{Store, host_port};

pub async fn run(options: &PairOptions, data_dir: Option<&Path>) -> Result<()> {
    let store = Store::open(data_dir).await?;
    if options.qr {
        return protocol::qr(&store).await;
    }
    if options.list {
        return protocol::emit(serde_json::to_value(store.read()?)?);
    }
    if let Some(id) = &options.revoke {
        store
            .update(|records| {
                records.receivers.retain(|r| &r.id != id);
                Ok(())
            })
            .await?;
        crate::control::stop_revoked(id).await?;
    } else if let [id, host] = options.set_host.as_slice() {
        let value = if host == "clear" || host.is_empty() {
            None
        } else {
            host_port(host, 9443)?;
            Some(host.to_owned())
        };
        store
            .update(|records| {
                records
                    .receivers
                    .iter_mut()
                    .find(|r| r.id == *id)
                    .context("peer_not_paired")?
                    .manual_host = value;
                Ok(())
            })
            .await?;
    }
    protocol::emit(json!({"status":"ok"}))
}
