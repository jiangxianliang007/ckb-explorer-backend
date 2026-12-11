use std::env;
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cmd = env::args().nth(1).unwrap_or_else(|| "api".into());
    match cmd.as_str() {
        "api" => ckb_explorer_api::serve().await,
        other => anyhow::bail!("unknown command {other:?}; phase 0-2 implements only `api` (blocksyncer/poolsyncer/worker are Phase 3/4)"),
    }
}
