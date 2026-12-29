/// Contexts a [`KEYWORDS`] row applies in.
const DECLARATION: &[&str] = &["declaration"];
const ANYWHERE: &[&str] = &[];
// Operation keywords only match the operation context. Templates have their own context.
const OPERATION: &[&str] = &["operation"];
const SERVICE: &[&str] = &["service"];
const RESOURCE: &[&str] = &["resource"];
const ERROR: &[&str] = &["error"];
const METADATA: &[&str] = &["metadata"];
const MIGRATION: &[&str] = &["migration"];
const EXAMPLE: &[&str] = &["example"];
/// Where a member may elide a resource entry: views and operation bodies.
const MEMBERS: &[&str] = &["structure", "operation"];
const TYPE: &[&str] = &["type"];
const ROLE: &[&str] = &["role"];

/// What each keyword, built-in type and built-in annotation means: the word
/// (`@name` for an annotation), where it means that, an explanation and a
/// small example. A context is `declaration` for the word that starts a
/// declaration, `type` for a built-in type, `example` inside an operation's
/// example, and otherwise the kind of declaration the word is in; no
/// contexts means anywhere. The text follows `docs/idl/reference.md` and
/// the decisions it cites; a test parses every example and hovers the word
/// in it, so each row is reachable and each example is valid syntax.
pub(super) const KEYWORDS: &[Row] = &[
    // ---- declarations ------------------------------------------------------
    (
        "service",
        DECLARATION,
        "Declares a service: its `version` and `protocol` (both required), its `auth` scheme, and the `operations`, root `resources` and `errors` it serves.",
        "service Weather {\n    version \"2026-10-01\"\n    protocol json\n    auth bearer\n    operations [Ping]\n    resources [City]\n}",
    ),
    (
        "resource",
        DECLARATION,
        "Declares a resource by what it is: its identifiers (`id`), its properties (`property`) and, with `in`, a parent whose identifiers it inherits. Operations attach themselves with a role such as `reads`; a resource never lists them.",
        "resource City in Country {\n    id cityId: CityId\n    property name: CityName\n}",
    ),
    (
        "operation",
        DECLARATION,
        "Declares an operation: its `http` binding, its anonymous `input` and `output` bodies and its `errors`. A role after the name (`reads City`) attaches it to a resource; `readonly`, `idempotent`, `anonymous` and `internal` go before `operation`.",
        "readonly operation GetCity reads City {\n    http GET \"/cities/{cityId}\"\n    input { $cityId }\n    output { city: CityData }\n    errors [CityNotFound]\n}",
    ),
    (
        "structure",
        DECLARATION,
        "Declares a structure of named members. A member is required unless marked `?`, and `= value` gives it a default. `for Resource` makes the structure a view of a resource.",
        "structure Coordinates {\n    latitude: double { range -90..90 }\n    longitude: double\n    label?: string\n}",
    ),
    (
        "union",
        DECLARATION,
        "Declares a tagged union: a value is exactly one of its members. A member without a type carries nothing.",
        "union Shape {\n    circle: Circle\n    square: Square\n    empty\n}",
    ),
    (
        "error",
        DECLARATION,
        "Declares an error: a structure sent with an HTTP `status`, 4xx for a client fault and 5xx for a server fault. `retryable` lets clients retry. Operations and services list their errors in `errors [..]`.",
        "error CityNotFound {\n    status 404\n    message: string\n}",
    ),
    (
        "enum",
        DECLARATION,
        "Declares an enum. A value's name is also its wire value unless `= \"..\"` gives another. `enum Name: integer` declares an integer enum, whose values are numbers.",
        "enum Size {\n    SMALL = \"small\"\n    LARGE\n}",
    ),
    (
        "list",
        DECLARATION,
        "Declares a list of one item type. The constraints in braces are the list's own: `length` bounds the number of items and `unique` forbids duplicates.",
        "list CityList: CityData { length ..100 }",
    ),
    (
        "map",
        DECLARATION,
        "Declares a map from a key type to a value type. Keys are strings or string enums; `length` bounds the number of entries.",
        "map Labels: string -> LabelValue { length ..50 }",
    ),
    (
        "metadata",
        DECLARATION,
        "Declares a project metadata key: what it applies to after `on`, an optional value type, and optional `conflicts` and `retention`. It is applied as `@key` or `@key(value)`.",
        "metadata tier on operation: enum { GOLD, SILVER }",
    ),
    (
        "migration",
        DECLARATION,
        "Declares how the current model serves the previous release: each step (`rename`, `require`, `add`, `move`, `reshape`, `remove operation`, `remove role`, `remove scope`, `narrow role`, `behavior`, `sunset`, `retype`) is one breaking change since then. The compiler checks the steps against the frozen release.",
        "migration \"2026-11-01\" from \"2026-10-01\" {\n    rename CityData.label -> name\n}",
    ),
    (
        "rule",
        DECLARATION,
        "Declares a policy rule the compiler checks on the package's model. `every .. must ..` requires a condition and `no ..` forbids a match. A violation fails the build unless excused by `except` or reported as `advice`.",
        "rule Documented {\n    every operation\n    must documented\n}",
    ),
    (
        "template",
        DECLARATION,
        "Adds `input` and `output` members, `errors` and `paginated` arguments to every operation of the role. An operation cannot repeat a member or pagination key from its template.",
        "template lists {\n    paginated(items: items)\n}",
    ),
    (
        "except",
        DECLARATION,
        "Excuses a rule violation for a shape, operation or resource. `because` gives the reason. The compiler rejects unused exceptions and exceptions to `strict` or `advice` rules.",
        "except Documented for Ping because \"a health check\"",
    ),
    (
        "protocol",
        DECLARATION,
        "Declares a protocol and its settings. Not supported by the compiler yet; a service names the built-in Crucible JSON protocol with `protocol json`.",
        "protocol json {}",
    ),
    (
        "conversion",
        DECLARATION,
        "Declares a reusable type change, served by a hook, for the `retype` steps between the two types. Not supported by the compiler yet.",
        "conversion MicroUsd -> Money by hook",
    ),
    // ---- modifiers ---------------------------------------------------------
    (
        "readonly",
        // An operation's modifier, and a flag rules test; not a property's.
        &["operation", "rule"],
        "Marks an operation that only reads, so it is safe to call again. Under `http`, GET and HEAD must be `readonly`; the `reads` and `lists` roles imply it.",
        "readonly operation GetStatus {\n    http GET \"/status\"\n}",
    ),
    (
        "idempotent",
        ANYWHERE,
        "Marks an operation whose effect is the same however often it is repeated with the same input, so clients may retry it. PUT and DELETE must be `idempotent` or `readonly`; the `puts` and `deletes` roles and a `@token` input member imply it.",
        "idempotent operation PutCity puts City {\n    http PUT \"/cities/{cityId}\"\n    input { $cityId }\n}",
    ),
    (
        "anonymous",
        ANYWHERE,
        "Marks an operation that takes no credential: it opts out of the service's `auth`, so anyone may call it and there is no caller to authorize. It says nothing about who sees the operation; `internal` does that.",
        "anonymous readonly operation Ping {\n    http GET \"/ping\"\n}",
    ),
    (
        "public",
        ANYWHERE,
        "Deprecated: write `anonymous`. Marks an operation that takes no credential; accepted with a warning until the next minor release.",
        "public readonly operation Ping {\n    http GET \"/ping\"\n}",
    ),
    (
        "sparse",
        &["list", "map"],
        "Lets the elements of a list, or the values of a map, be null. A dense collection (the default) refuses a null element.",
        "sparse list ResultRow: CypherValue",
    ),
    (
        "strict",
        ANYWHERE,
        "Makes a structure or input refuse members the model does not define: the server answers an unknown member with a validation error. Clients never enforce it, so a newer service can add members.",
        "operation CreateCity {\n    strict input {\n        name: string\n    }\n}",
    ),
    (
        "internal",
        ANYWHERE,
        "Hides a shape, member, operation, resource or enum value from the external audience: clients and docs generated for external callers leave it out. The server still serves it.",
        "structure City {\n    name: string\n    internal shardId?: string\n}",
    ),
    (
        "sensitive",
        ANYWHERE,
        "Marks a shape, member or operation whose values are redacted from logs and debug output.",
        "structure Login {\n    user: string\n    sensitive password: string\n}",
    ),
    (
        "clearable",
        ANYWHERE,
        "Marks an optional operation input member: absence leaves the value unchanged, JSON null clears it, and a value sets it. The member's own type does not admit null. Requires generator support for the clearable capability.",
        "operation UpdateNote {\n    input {\n        clearable description?: string\n    }\n}",
    ),
    // ---- resources ---------------------------------------------------------
    (
        "id",
        RESOURCE,
        "Declares an identifier of the resource. Identifiers are strings or string enums, and a child resource inherits its parent's.",
        "resource City {\n    id cityId: CityId\n}",
    ),
    (
        "property",
        RESOURCE,
        "Declares a property of the resource. Views and attached operations bind it with `$name`, taking its type and documentation.",
        "resource City {\n    id cityId: CityId\n    property name: CityName\n}",
    ),
    (
        "readonly",
        RESOURCE,
        "On a property: the service assigns it. A `creates`, `puts` or `updates` input cannot bind it; views and outputs return it.",
        "resource City {\n    id cityId: CityId\n    readonly property createdAt: DateTime\n}",
    ),
    (
        "immutable",
        RESOURCE,
        "On a property: set by a `creates` or `puts` input and fixed afterwards, so an `updates` input cannot bind it and changing it replaces the resource. Some `creates` or `puts` must bind it. `immutable writeonly` is set once and never returned.",
        "resource Graph {\n    id graphId: GraphId\n    immutable property homeRegion: Region\n}",
    ),
    (
        "writeonly",
        RESOURCE,
        "On a property: written by inputs and never returned, so no view or output may show it and `$*` leaves it out. `immutable writeonly` is set once at creation.",
        "resource Account {\n    id accountId: AccountId\n    writeonly property password: Password\n}",
    ),
    (
        "as",
        RESOURCE,
        "On an identifier: its name in the resource's own views and outputs, where `$cityId` and `$*` show it under this name. Inputs still bind it by its identifier name, the URI label's.",
        "resource City {\n    id cityId: CityId as id\n}",
    ),
    (
        "in",
        RESOURCE,
        "Makes the resource a child of another: it inherits the parent's identifiers and is addressed by both.",
        "resource District in City {\n    id districtId: DistrictId\n}",
    ),
    // ---- operations --------------------------------------------------------
    (
        "http",
        OPERATION,
        "The operation's HTTP binding: method, URI and success status (200 unless `->` gives another). A `{label}` in the URI binds the input member of that name; `{name+}` is greedy.",
        "operation CreateCity {\n    http POST \"/cities\" -> 201\n}",
    ),
    (
        "input",
        &["operation", "migration"],
        "The operation's input: an anonymous body of members, never a named type. `$name` binds an identifier or property of the operation's resource; `strict input` refuses unknown members.",
        "operation GetCity reads City {\n    input {\n        $cityId\n        @query verbose?: boolean\n    }\n}",
    ),
    (
        "output",
        &["operation", "migration"],
        "The operation's output: an anonymous body of members, or `output stream Event` for a typed response sequence. A member whose type is a `for` view of a resource, or a list or map of one, carries the resource's properties.",
        "operation GetCity reads City {\n    output {\n        city: CityData\n    }\n}",
    ),
    (
        "stream",
        OPERATION,
        "Returns a typed response sequence: `output stream Event`. The item is a named structure or union. Rust handlers return `Result<EventStream<Event>>`; TypeScript callers iterate a `ResponseStream<Event>`. Opening and iteration can both fail.",
        "operation Watch {\n    http GET \"/events\"\n    output stream Progress\n}",
    ),
    (
        "errors",
        OPERATION,
        "The errors this operation may return, besides the service's.",
        "operation GetCity {\n    errors [CityNotFound]\n}",
    ),
    (
        "errors",
        SERVICE,
        "Errors every operation of the service may return, after its own.",
        "service Weather {\n    errors [ThrottlingError]\n}",
    ),
    (
        "example",
        &["operation", "example"],
        "A worked example: an input with the output or the error it produces, checked against the shapes and shown in docs and OpenAPI.",
        "operation GetCity {\n    example \"Lisbon\" {\n        input { cityId: \"lis\" }\n        output { city: { name: \"Lisbon\" } }\n    }\n}",
    ),
    (
        "input",
        EXAMPLE,
        "The example's input values.",
        "operation GetCity {\n    example \"Lisbon\" {\n        input { cityId: \"lis\" }\n    }\n}",
    ),
    (
        "output",
        EXAMPLE,
        "The output the example's input produces.",
        "operation GetCity {\n    example \"Lisbon\" {\n        output { city: { name: \"Lisbon\" } }\n    }\n}",
    ),
    (
        "error",
        EXAMPLE,
        "The error the example's input produces, by name, with its values.",
        "operation GetCity {\n    example \"Unknown\" {\n        input { cityId: \"x\" }\n        error CityNotFound { message: \"no such city\" }\n    }\n}",
    ),
    (
        "paginated",
        OPERATION,
        "Paginates the operation: the members that carry the input token, the output token, the items and the page size. A value the operation leaves out comes from the service's defaults.",
        "operation ListCities {\n    paginated(inputToken: nextToken, outputToken: nextToken, items: cities)\n}",
    ),
    (
        "paginated",
        SERVICE,
        "Pagination defaults every paginated operation inherits; an operation's own values win.",
        "service Weather {\n    paginated(inputToken: nextToken, outputToken: nextToken)\n}",
    ),
    (
        "requires",
        OPERATION,
        "What the caller must hold before the operation runs: a permission on the resource instance the bindings identify (`on Inbox`, `on Template(content.template.templateId)`, `on Inbox(*)`), optionally `when` a condition on the input holds. Every clause must hold. `requires none` says no permission is needed, `requires pending because \"..\"` defers to the handler during migration, and `by handler` declares a check the handler discharges.",
        "operation SendMessage on Message collection {\n    requires mailSend on Inbox\n    requires read on Template(content.template.templateId) when has content.template\n}",
    ),
    (
        "assigns",
        OPERATION,
        "What an operation that can change who holds a role assigns (docs/roles.md §4.5): `assigns <member> at <Resource>` names the input member holding the roles granted, `assigns loaded at <Resource>` the stored roles a revocation reads, and `assigns none because \"..\"` says it writes no binding. The first two are an obligation: the handler checks each role with `roles::assign`, or the response fails. An operation whose input carries a `@roleTypes` value, or that writes a resource holding one, must say one of them.",
        "operation PutRoleBinding on Organization {\n    requires roleBindingManage\n    assigns role at Organization\n}",
    ),
    (
        "filters",
        OPERATION,
        "Answers a listing with only the instances the caller holds the permission on: the service's authorizer says what is visible under the bound parent, and the handler filters to it.",
        "operation ListInboxes lists Inbox {\n    filters read on Inbox\n}",
    ),
    (
        "permission",
        RESOURCE,
        "A permission the resource accepts: its symbol in generated code, and its value, stored in grants and audit records with the resource's authorization name. `internal` keeps it out of client SDKs, docs and 403 bodies.",
        "resource Inbox {\n    /// Send from this address.\n    permission mailSend = \"mail:send\"\n}",
    ),
    (
        "creates",
        OPERATION,
        "Attaches the operation to a resource as its create. The input binds only the parent's identifiers; the server assigns the new one (a client-chosen identifier is `puts`).",
        "operation CreateCity creates City {\n    http POST \"/cities\" -> 201\n}",
    ),
    (
        "puts",
        OPERATION,
        "Attaches the operation as the resource's create-or-replace at a client-chosen identifier. The input binds every identifier; implies `idempotent`.",
        "operation PutCity puts City {\n    http PUT \"/cities/{cityId}\"\n    input { $cityId }\n}",
    ),
    (
        "reads",
        OPERATION,
        "Attaches the operation as the read of one resource instance. The input binds every identifier, inherited ones too; implies `readonly`.",
        "operation GetCity reads City {\n    http GET \"/cities/{cityId}\"\n    input { $cityId }\n}",
    ),
    (
        "updates",
        OPERATION,
        "Attaches the operation as the update of one resource instance. The input binds every identifier. It implies nothing about repeating: an update that is safe to repeat says `idempotent`, and one served by PUT must.",
        "operation UpdateCity updates City {\n    http PATCH \"/cities/{cityId}\"\n    input { $cityId, $name? }\n}",
    ),
    (
        "deletes",
        OPERATION,
        "Attaches the operation as the delete of one resource instance. The input binds every identifier; implies `idempotent`.",
        "operation DeleteCity deletes City {\n    http DELETE \"/cities/{cityId}\" -> 204\n    input { $cityId }\n}",
    ),
    (
        "lists",
        OPERATION,
        "Attaches the operation as the list of a resource's collection. The input binds only the parent's identifiers; implies `readonly`.",
        "operation ListCities lists City {\n    http GET \"/cities\"\n}",
    ),
    (
        "on",
        OPERATION,
        "Attaches any other operation to a resource: to one instance, binding every identifier, or with `collection` to the collection, binding only the parent's.",
        "operation RevertCity on City {\n    http POST \"/cities/{cityId}/revert\"\n    input { $cityId }\n}",
    ),
    (
        "collection",
        OPERATION,
        "After `on Resource`: the operation acts on the collection, so its input binds only the parent's identifiers.",
        "operation BatchGetCities on City collection {\n    http POST \"/cities/batch-get\"\n}",
    ),
    // ---- services ----------------------------------------------------------
    (
        "versionHeader",
        SERVICE,
        "The HTTP header carrying the API release, default Crucible-Version. An RFC 9110 token of at most 64 bytes; reserved and model-bound headers are refused. Names compare without case; documentation retains the spelling given.",
        "service Weather {\n    versionHeader \"Weather-Version\"\n}",
    ),
    (
        "unversioned",
        SERVICE,
        "Requests without a release: oldest (default) serves the oldest supported release; required refuses with HTTP 400. Sender-signed operations keep their current-release exemption.",
        "service Weather {\n    unversioned required\n}",
    ),
    (
        "version",
        SERVICE,
        "The service's API version. A release is frozen under it (`releases/<version>.json`) and generated clients send it. Every service declares one.",
        "service Weather {\n    version \"2026-10-01\"\n}",
    ),
    (
        "title",
        SERVICE,
        "A human-readable title for the service's documentation.",
        "service Weather {\n    title \"Weather\"\n}",
    ),
    (
        "protocol",
        SERVICE,
        "The service's wire protocol. `json`, Crucible JSON, is the one supported today.",
        "service Weather {\n    protocol json\n}",
    ),
    (
        "auth",
        SERVICE,
        "The service's authentication scheme. `bearer` is the one supported today; `anonymous` on an operation opts out.",
        "service Weather {\n    auth bearer\n}",
    ),
    (
        "operations",
        SERVICE,
        "Operations the service serves directly. Operations attached to its resources come with them.",
        "service Weather {\n    operations [Ping, Status]\n}",
    ),
    (
        "notFound",
        SERVICE,
        "The error the service answers a missing resource with: one of the package's own errors, with status 404. The compiler adds it, instead of `crucible.errors#NotFoundException`, to every operation with a `requires`, `filters` or `by handler` clause (except one whose every clause is on a root resource with `*`, which hides nothing) and to every `requires pending` operation. A hidden resource is answered with it too, built by the service's `not_found_factory`, so the two read alike.",
        "service Weather {
    notFound CityNotFound
}",
    ),
    (
        "resources",
        SERVICE,
        "The root resources the service serves. The operations attached to them, and to their child resources, are part of the service.",
        "service Weather {\n    resources [City]\n}",
    ),
    // ---- structures and members --------------------------------------------
    (
        "for",
        &["structure"],
        "Makes the structure a view of a resource: `$name` members bind its identifiers and properties, with their types and docs. An output member of the view's type, or a list or map of it, carries those bindings. `for A, B` serves several resources, whose shown members must be identical.",
        "structure CityData for City {\n    $cityId as id\n    $name\n}",
    ),
    (
        "for",
        &["except"],
        "The shape, operation or resource the exception applies to.",
        "except Documented for Ping because \"a health check\"",
    ),
    (
        "include",
        ANYWHERE,
        "Copies another structure's members here, with their docs and annotations; further members may follow.",
        "structure CityError {\n    include RequestIdMixin\n    message: string\n}",
    ),
    (
        "as",
        MEMBERS,
        "Binds a resource identifier or property under another member name.",
        "structure CityData for City {\n    $cityId as id\n}",
    ),
    (
        "$*",
        &["structure"],
        "In a `for` view: every identifier the resource declares, under its `as` name, then every property that is not `writeonly`, in declaration order, each with the property's presence. Inherited identifiers are not included; `$name?` after `$*` makes one entry optional in this view.",
        "structure CityData for City {\n    $*\n    $population?\n}",
    ),
    // ---- errors ------------------------------------------------------------
    (
        "status",
        ERROR,
        "The HTTP status the error is sent with: 4xx for a client fault, 5xx for a server fault.",
        "error CityNotFound {\n    status 404\n}",
    ),
    (
        "retryable",
        ERROR,
        "Clients may retry a request that failed with this error. `retryable throttling` also marks it as throttling, so clients back off.",
        "error TooManyRequests {\n    status 429\n    retryable throttling\n}",
    ),
    (
        "throttling",
        ERROR,
        "After `retryable`: the error means the caller is being throttled, so clients back off before retrying.",
        "error TooManyRequests {\n    status 429\n    retryable throttling\n}",
    ),
    // ---- metadata ----------------------------------------------------------
    (
        "on",
        METADATA,
        "What the key applies to: `service`, `resource`, `operation`, `structure`, `union`, `error`, `enum`, `scalar`, `list`, `map`, `member` or `enum value`.",
        "metadata owner on operation, member: string",
    ),
    (
        "enum",
        METADATA,
        "`: enum { .. }` makes the key's value one of the listed values. `enum` and `enum value` are also targets.",
        "metadata tier on operation: enum { GOLD, SILVER }",
    ),
    (
        "conflicts",
        METADATA,
        "Keys, built-in annotations or modifiers this key cannot be combined with.",
        "metadata auditField on member conflicts sensitive",
    ),
    (
        "retention",
        METADATA,
        "`retention source` keeps the key for the compiler: it is checked and never written to the IR. `runtime`, the default, reaches generated code.",
        "metadata review on operation: string retention source",
    ),
    // ---- migrations --------------------------------------------------------
    (
        "from",
        MIGRATION,
        "In a migration's header, the release it serves from the current model; in `move`, the operation's old method and URI.",
        "migration \"2026-11-01\" from \"2026-10-01\" {\n    move GetCity from GET \"/city/{cityId}\"\n}",
    ),
    (
        "rename",
        MIGRATION,
        "Declares a member renamed since the previous release: its old path, then its new name.",
        "migration \"2026-11-01\" from \"2026-10-01\" {\n    rename CityData.label -> name\n}",
    ),
    (
        "require",
        MIGRATION,
        "Declares an optional input member made required. Old requests without it get the `default`, or a hook supplies it.",
        "migration \"2026-11-01\" from \"2026-10-01\" {\n    require CreateCity.input.region default EU\n}",
    ),
    (
        "default",
        MIGRATION,
        "The value old requests get for a member that became required.",
        "migration \"2026-11-01\" from \"2026-10-01\" {\n    require CreateCity.input.region default EU\n}",
    ),
    (
        "add",
        MIGRATION,
        "Declares a new enum value or error and what old versions see instead (`downgrade`).",
        "migration \"2026-11-01\" from \"2026-10-01\" {\n    add CityStatus.RETIRED downgrade CLOSED\n}",
    ),
    (
        "downgrade",
        MIGRATION,
        "What old versions see instead of the added enum value or error.",
        "migration \"2026-11-01\" from \"2026-10-01\" {\n    add CityStatus.RETIRED downgrade CLOSED\n}",
    ),
    (
        "move",
        MIGRATION,
        "Declares an operation's route changed; old versions keep the old method and URI.",
        "migration \"2026-11-01\" from \"2026-10-01\" {\n    move GetCity from GET \"/city/{cityId}\"\n}",
    ),
    (
        "reshape",
        MIGRATION,
        "Declares members restructured; a hook converts between the old and new shapes.",
        "migration \"2026-11-01\" from \"2026-10-01\" {\n    reshape CityData { latitude, longitude } -> location by hook\n}",
    ),
    (
        "remove",
        MIGRATION,
        "`remove operation Name`: the operation is gone, and old versions keep it through a version-scoped handler. `remove role name` and `remove scope name`: bindings stored under its value no longer match.",
        "migration \"2026-11-01\" from \"2026-10-01\" {\n    remove operation GetWeather\n}",
    ),
    (
        "narrow",
        MIGRATION,
        "`narrow role name`: the role grants less, binds at fewer scopes, or admits fewer kinds of principal; its holders are refused what they had.",
        "migration \"2026-11-01\" from \"2026-10-01\" {\n    narrow role graphWriter\n}",
    ),
    (
        "behavior",
        MIGRATION,
        "Declares a behaviour change with no shape difference; the handler branches on a generated version constant.",
        "migration \"2026-11-01\" from \"2026-10-01\" {\n    behavior ListCities.excludesClosed\n}",
    ),
    (
        "sunset",
        MIGRATION,
        "The date the previous release stops being supported; callers at it get a `Sunset` header.",
        "migration \"2026-11-01\" from \"2026-10-01\" {\n    sunset \"2028-11-01\"\n}",
    ),
    (
        "retype",
        MIGRATION,
        "Declares a member's type changed, converted by a hook.",
        "migration \"2026-11-01\" from \"2026-10-01\" {\n    retype CityData.population -> Count by hook\n}",
    ),
    (
        "by",
        &["migration", "conversion"],
        "`by hook` names a function the service implements to convert between versions; `by async hook`, one that may do I/O.",
        "migration \"2026-11-01\" from \"2026-10-01\" {\n    retype CityData.population -> Count by hook\n}",
    ),
    (
        "hook",
        &["migration", "conversion"],
        "A conversion the service implements in code, generated as a typed function the build requires.",
        "migration \"2026-11-01\" from \"2026-10-01\" {\n    retype CityData.population -> Count by hook\n}",
    ),
    (
        "async",
        &["migration", "conversion"],
        "`by async hook`: the conversion may do I/O, such as an extra read, which the source makes visible.",
        "migration \"2026-11-01\" from \"2026-10-01\" {\n    retype CityData.population -> Count by async hook\n}",
    ),
    // ---- constraints -------------------------------------------------------
    (
        "length",
        ANYWHERE,
        "Bounds a length, inclusive at both ends: the characters of a string, the bytes of a blob, the items of a list or the entries of a map. Either end may be left open (`1..`, `..64`).",
        "string CityName { length 1..64 }",
    ),
    (
        "range",
        ANYWHERE,
        "Bounds a number, inclusive at both ends. Either end may be left open (`0..`, `..5`).",
        "integer Population { range 0.. }",
    ),
    (
        "pattern",
        ANYWHERE,
        "A regular expression (ECMA-262) a string must match.",
        "string CityCode { pattern \"^[A-Z]{3}$\" }",
    ),
    (
        "unique",
        ANYWHERE,
        "The list's items must be distinct.",
        "list Tags: Tag { unique }",
    ),
    (
        "format",
        ANYWHERE,
        "A timestamp's wire format: `date-time` (RFC 3339, the default), `http-date` or `epoch-seconds`.",
        "timestamp HttpDate { format http-date }",
    ),
    (
        "mediaType",
        ANYWHERE,
        "The media type of a blob's or string's content. It belongs to the type; a member cannot set one.",
        "blob Photo { mediaType \"image/jpeg\" }",
    ),
    // ---- annotations -------------------------------------------------------
    (
        "@query",
        ANYWHERE,
        "Binds an input member to a query parameter, named after the member unless a name is given.",
        "operation ListCities {\n    input {\n        @query(\"max\") maxResults?: integer\n    }\n}",
    ),
    (
        "@header",
        ANYWHERE,
        "Binds a member of an input, output or error to the HTTP header it names.",
        "operation GetCity {\n    output {\n        @header(\"X-Request-Id\") requestId?: string\n    }\n}",
    ),
    (
        "@payload",
        ANYWHERE,
        "Makes the member the whole HTTP body, so no other member is body. At most one per message.",
        "operation PutPhoto {\n    input {\n        @payload photo: Photo\n    }\n}",
    ),
    (
        "@token",
        ANYWHERE,
        "Marks the input member a client fills with a fresh idempotency token: at most one per input, an optional string. It makes the operation idempotent.",
        "operation CreateCity {\n    input {\n        @token clientToken?: string\n    }\n}",
    ),
    (
        "@sender",
        ANYWHERE,
        "Declares a sender-signed operation (a webhook receiver): a third party calls it and proves itself with a signature it computes, carried in the named input member's request header. The operation is `anonymous`; the reference says who calls it, and clients, the service CLI and MCP leave it out.",
        "@sender(\"Stripe\", signature: signature)
anonymous operation RecordStripeEvent {
    http POST \"/stripe-events\"
    input {
        @header(\"Stripe-Signature\") signature: string
    }
}",
    ),
    (
        "@since",
        ANYWHERE,
        "The version that added it.",
        "@since(\"2026-10-01\")\nstructure CityData {}",
    ),
    (
        "@deprecated",
        ANYWHERE,
        "Deprecated: `message` says why and what to use instead, `since` when.",
        "@deprecated(message: \"Use CityData.\", since: \"2026-09\")\nstructure OldCity {}",
    ),
    (
        "@unstable",
        ANYWHERE,
        "Not stable yet: it may still change.",
        "@unstable\nstructure CityPreview {}",
    ),
    (
        "@externalDocs",
        ANYWHERE,
        "Links to further documentation, as name and URL pairs.",
        "@externalDocs(\"Guide\" = \"https://example.com/guide\")\nstructure CityData {}",
    ),
    (
        "@permissionOnly",
        ANYWHERE,
        "A permission no operation requires: the service's policy checks it (a role bundle, a delegation rule). Docs list it in its own table.",
        "resource Inbox {\n    @permissionOnly\n    permission export = \"inbox:export\"\n}",
    ),
    (
        "@notGrantable",
        ANYWHERE,
        "A permission the service's policy confers whole, such as an administrator bundle: never offered for composition in a grant picker.",
        "resource Workspace {\n    @notGrantable\n    permission admin = \"workspace:admin\"\n}",
    ),
    (
        "@aliasOf",
        ANYWHERE,
        "Keeps a renamed permission's old value as a deprecated alias of the named primary: a grant stored under it still satisfies a check of the primary. Requirements name the primary.",
        "resource Inbox {\n    @deprecated @aliasOf(mailSend)\n    permission emailSend = \"email:send\"\n}",
    ),
    (
        "@authorizationName",
        ANYWHERE,
        "The resource's name in grants and audit records, instead of its shape name in lowerCamelCase. Set it before renaming a shape whose permissions are released: the name is stored data.",
        "@authorizationName(\"inbox\")\nresource Mailbox {\n    id inboxId: string\n}",
    ),
    (
        "@permissionTypes",
        ANYWHERE,
        "Checks the hand-written wire enum of resource types a grant names, both ways: every value is the authorization name of a resource with permissions, and every resource with grantable permissions is a value or listed in `exclude`.",
        "@permissionTypes(exclude: [Webhook])\nenum ResourceType {\n    inbox = \"inbox\"\n}",
    ),
    (
        "@roleTypes",
        ANYWHERE,
        "Checks the hand-written wire enum of role values against the service's roles, both ways: every value is a role's value, and every role has one.",
        "@roleTypes\nenum Role {\n    OWNER = \"owner\"\n}",
    ),
    (
        "@scopeTypes",
        ANYWHERE,
        "Checks the hand-written wire enum of scope values against the service's scopes, both ways: every value is a scope's value, and every scope has one.",
        "@scopeTypes\nenum RoleScopeType {\n    ORGANIZATION = \"organization\"\n}",
    ),
    (
        "scope",
        DECLARATION,
        "Declares a place a role binding is made at: one instance of a resource (`on Graph`), every instance of it under one parent (`on Graph(*)`), or the whole service (`on service`). The string is its value in stored bindings. A binding covers its resource and everything beneath it along `in`.",
        "scope allGraphs = \"allGraphs\" on Graph(*)",
    ),
    (
        "role",
        DECLARATION,
        "Declares a role: a named set of permissions, bound at the scopes `at` lists. The string is its value in stored bindings. `includes` adds other roles' grants, `grants R [..]` names permissions of a resource (`[*]` is every one that is not `@permissionOnly`), `holders` limits who may hold it and `assignedBy` who may grant it.",
        "role graphWriter = \"graphWriter\" {\n    at [allGraphs, graph]\n    grants Graph [read, write]\n}",
    ),
    (
        "at",
        ROLE,
        "The scopes a binding of the role may be made at. Each permission it grants must be on a resource one of them covers, unless the grant is `by service`.",
        "role graphReader = \"graphReader\" {\n    at [allGraphs, graph]\n}",
    ),
    (
        "includes",
        ROLE,
        "Other roles whose grants this one has too. Inclusion is acyclic.",
        "role graphAdmin = \"graphAdmin\" {\n    includes [graphWriter]\n}",
    ),
    (
        "grants",
        ROLE,
        "Permissions of one resource the role grants on every instance its binding covers: by symbol, `[*]` for every one that is not `@permissionOnly`, or `[* except [..]]`. `by service` marks a grant the service decides through a relationship the resources do not have; its `///` says when.",
        "role graphAdmin = \"graphAdmin\" {\n    grants Graph [manage, create]\n    /// While the graph is live.\n    grants GraphHistory [read] by service\n}",
    ),
    (
        "holders",
        ROLE,
        "The kinds of principal that may hold the role: values of the service's `principals` enum. Absent, every kind may.",
        "role owner = \"owner\" {\n    holders [USER]\n}",
    ),
    (
        "assignedBy",
        ROLE,
        "The roles whose holders alone may grant or revoke this one, at a scope covering the binding's. Absent, whoever the binding operation admits.",
        "role owner = \"owner\" {\n    assignedBy [owner]\n}",
    ),
    (
        "roles",
        SERVICE,
        "The service's roles, in catalogue order: the order a role picker shows. `custom` says customers may define more at runtime; `direct` that the service also grants permissions outside roles. Either turns off `roles.ungranted`.",
        "service Leyline {\n    roles [owner, graphReader, graphWriter]\n}",
    ),
    (
        "scopes",
        SERVICE,
        "The scopes the service's roles bind at, in catalogue order.",
        "service Leyline {\n    scopes [organization, allGraphs, graph]\n}",
    ),
    (
        "principals",
        SERVICE,
        "The enum of principal kinds whose values a role's `holders` names.",
        "service Leyline {\n    principals PrincipalType\n}",
    ),
    (
        "@mutability",
        ANYWHERE,
        "Declares when a member that binds no resource property, such as a create-time parameter, can be written and read: `full`, `create`, `createAndRead`, `read` or `write`. Infrastructure generators read it.",
        "operation CreateInbox creates Inbox {\n    input {\n        @mutability(create) localPart: string\n    }\n}",
    ),
    // ---- built-in types ----------------------------------------------------
    (
        "string",
        TYPE,
        "Text, a sequence of Unicode characters. `length`, `pattern` and `mediaType` constrain it.",
        "string CityName { length 1..64 }",
    ),
    (
        "boolean",
        TYPE,
        "`true` or `false`.",
        "structure Flags {\n    enabled: boolean = false\n}",
    ),
    (
        "byte",
        TYPE,
        "An 8-bit signed integer.",
        "byte Level { range 0..9 }",
    ),
    (
        "short",
        TYPE,
        "A 16-bit signed integer.",
        "short Year { range 1..9999 }",
    ),
    (
        "integer",
        TYPE,
        "A 32-bit signed integer.",
        "integer Population { range 0.. }",
    ),
    (
        "long",
        TYPE,
        "A 64-bit signed integer.",
        "long ByteCount { range 0.. }",
    ),
    (
        "float",
        TYPE,
        "A 32-bit IEEE 754 floating-point number.",
        "float Ratio { range 0..1 }",
    ),
    (
        "double",
        TYPE,
        "A 64-bit IEEE 754 floating-point number.",
        "double Latitude { range -90..90 }",
    ),
    (
        "bigInteger",
        TYPE,
        "An integer of any size.",
        "bigInteger Huge",
    ),
    (
        "bigDecimal",
        TYPE,
        "A decimal number of any precision.",
        "bigDecimal Amount",
    ),
    (
        "timestamp",
        TYPE,
        "A point in time. On the wire it is an RFC 3339 `date-time` unless the type or member declares `format http-date` or `format epoch-seconds`.",
        "timestamp DateTime",
    ),
    (
        "blob",
        TYPE,
        "Raw bytes. `mediaType` names their type and `length` bounds their size.",
        "blob Photo { mediaType \"image/jpeg\" }",
    ),
    (
        "document",
        TYPE,
        "An untyped JSON-like value: null, a boolean, number, string, list or object.",
        "document Settings",
    ),
];

/// One row of [`KEYWORDS`]: word, contexts, explanation, example.
pub(super) type Row = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static str,
);

/// The row for `word` in `context`.
pub(super) fn keyword(word: &str, context: &str) -> Option<&'static Row> {
    KEYWORDS.iter().find(|(name, contexts, _, _)| {
        *name == word && (contexts.is_empty() || contexts.contains(&context))
    })
}
