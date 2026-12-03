package clearable_test

import (
	"context"
	"os"
	"testing"

	sdk "example.com/clearable"
)

func TestClearable(t *testing.T) {
	client, err := sdk.NewNotesClient(sdk.Config{Endpoint: os.Getenv("CLEARABLE_URL"), MaxAttempts: 1})
	if err != nil {
		t.Fatal(err)
	}
	check := func(_ sdk.Unit, err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	ctx := context.Background()
	input := &sdk.UpdateInput{}
	check(client.Update(ctx, input))
	input.SetDescription("before-clear")
	input.ClearDescription()
	if !input.IsNullDescription() || input.HasOther() {
		t.Fatal("clear must mark only the selected member as null")
	}
	check(client.Update(ctx, input))
	input.SetDescription("set")
	check(client.Update(ctx, input))
	input = &sdk.UpdateInput{}
	input.SetOther("keep")
	check(client.Update(ctx, input))

	document := &sdk.SetDocumentInput{}
	check(client.SetDocument(ctx, document))
	document.ClearValue()
	check(client.SetDocument(ctx, document))
	document.SetValue(map[string]any{"name": "set"})
	check(client.SetDocument(ctx, document))
	structure := &sdk.SetStructureInput{}
	check(client.SetStructure(ctx, structure))
	structure.ClearValue()
	check(client.SetStructure(ctx, structure))
	structure.SetValue(&sdk.Details{Name: "set"})
	check(client.SetStructure(ctx, structure))
	union := &sdk.SetUnionInput{}
	check(client.SetUnion(ctx, union))
	union.ClearValue()
	check(client.SetUnion(ctx, union))
	selection := &sdk.Selection{}
	selection.SetText("set")
	union.SetValue(selection)
	check(client.SetUnion(ctx, union))
}
