use notes_sdk::*;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The client sends Crucible-Version: 1 on every request.
    let client = NotesClient::new(runtime::Config::new(std::env::var("NOTES_ENDPOINT")?));

    // Placeholder values from the model's example "Clear description": replace them with your own before running.
    let input = ClearInput::builder()
        .clear_description()
        .other("keep")
        .build();

    client.clear(input).await?;
    Ok(())
}
