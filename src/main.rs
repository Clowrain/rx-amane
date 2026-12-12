fn main() -> anyhow::Result<()> {
    rx_amane::load_dotenv();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(rx_amane::serve())
}
