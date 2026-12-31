use spark_ssr_html_rust::{NativeRegistry, Result, run_cli};

#[tokio::main]
async fn main() -> Result<()> {
    run_cli(NativeRegistry::default(), true).await
}
