using System.Net;
using System.Text;
using System.Text.Json.Nodes;
using Example.PayloadBindings;
using Example.PayloadBindings.Models;

// A payload's Content-Type is the modelled Content-Type member, then the
// payload's media type, then a client-wide default header.
static class Program
{
    static void Check(bool value, string message) { if (!value) throw new Exception(message); }
    sealed class Handler : HttpMessageHandler
    {
        public string? Expected;
        public string ExpectedBody = "PNG";
        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken token)
        {
            var body = request.Content is null ? "" : Encoding.UTF8.GetString(await request.Content.ReadAsByteArrayAsync(token));
            Check(body == ExpectedBody, "payload body: " + body);
            var values = new List<string>();
            if (request.Headers.TryGetValues("Content-Type", out var requestValues)) values.AddRange(requestValues);
            if (request.Content is not null && request.Content.Headers.TryGetValues("Content-Type", out var contentValues)) values.AddRange(contentValues);
            Check(Expected is null ? values.Count == 0 : values.Count == 1 && values[0] == Expected,
                $"Content-Type = [{string.Join(", ", values)}], want {Expected}");
            return new HttpResponseMessage(HttpStatusCode.OK) { Content = new ByteArrayContent([]) };
        }
    }
    static async Task Main()
    {
        // An empty or malformed modelled value is sent as given, as the
        // other clients send it, never refused by .NET's header parser.
        foreach (var modelled in new string?[] { null, "image/png", "", "not a media type" })
        foreach (var configured in new string?[] { null, "image/jpeg" })
        {
            var handler = new Handler { Expected = modelled ?? "application/octet-stream" };
            using var http = new HttpClient(handler);
            var headers = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
            if (configured is not null) headers["Content-Type"] = configured;
            using var client = new PayloadBindingsClient(new() { Endpoint = "https://example.test", HttpClient = http, Headers = headers });
            var input = new UploadInput { DataValue = Encoding.UTF8.GetBytes("PNG") };
            if (modelled is not null) input.ContentType = modelled;
            await client.UploadAsync(input);
        }
        // Unmarked document payloads: omitted sends nothing, a value sends it, and an
        // explicit null sends the JSON literal `null` with the payload media type.
        var cases = new (string Label, PutDocumentInput Input, string Body, string? Type)[]
        {
            ("omitted", new PutDocumentInput(), "", null),
            ("value", new PutDocumentInput { Document = new JsonObject { ["name"] = "set" } }, "{\"name\":\"set\"}", "application/json"),
            ("null", new PutDocumentInput { Document = null }, "null", "application/json"),
        };
        foreach (var (label, input, body, type) in cases)
        {
            using var documentHttp = new HttpClient(new Handler { ExpectedBody = body, Expected = type });
            using var documentClient = new PayloadBindingsClient(new() { Endpoint = "https://example.test", HttpClient = documentHttp });
            if (label == "null") Check(input.DocumentPresence.IsNull, "the unmarked payload must be explicitly null in the input");
            if (label == "omitted") Check(!input.DocumentPresence.IsSet, "the unmarked payload must be omitted");
            await documentClient.PutDocumentAsync(input);
        }
        Console.WriteLine("C# payload Content-Type precedence passed");
    }
}
