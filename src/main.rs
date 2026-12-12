#[tokio::main]
async fn main() -> anyhow::Result<()> {
    rx_amane::serve().await
}
