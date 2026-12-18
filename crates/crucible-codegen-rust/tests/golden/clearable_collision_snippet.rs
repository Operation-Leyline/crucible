use notes_sdk::*;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The client sends Crucible-Version: 1 on every request.
    let client = NotesClient::new(runtime::Config::new(std::env::var("NOTES_ENDPOINT")?));

    // Placeholder values from the model's example "Clear description with a collision": replace them with your own before running.
    let input = CollisionInput::builder()
        .clear_description2()
        .clear_description("keep")
        .build();

    client.collision(input).await?;
    Ok(())
}
