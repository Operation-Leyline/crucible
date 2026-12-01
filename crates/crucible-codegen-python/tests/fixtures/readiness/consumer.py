from notes_client import AsyncNotesClient, NotesClient, UpdateInput


def update(client: NotesClient) -> None:
    client.update(UpdateInput())
    client.update(UpdateInput(description=None))
    client.update(UpdateInput(description="new description"))


async def update_async(client: AsyncNotesClient) -> None:
    await client.update(UpdateInput())
    await client.update(UpdateInput(description=None))
    await client.update(UpdateInput(description="new description"))
