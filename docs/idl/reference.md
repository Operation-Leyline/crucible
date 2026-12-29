# Crucible language reference

Working reference for the internal modelling language. It describes what
`crucible-lang` parses today; [decisions.md](decisions.md) says why. The
language is internal, so this changes as implementation teaches.

## Files and packages

A package is a directory with a `crucible.toml` whose `[model]` table names
the namespace, the language version and the source directories. Every
`.cru` file under those directories belongs to the package's single
namespace. File and declaration order never matter.

A package imports others in its manifest: `imports = ["crucible.errors"]`
names a bundled package, and `imports = ["org.standards"]` with
`[model.dependencies]` `"org.standards" = { path = "../standards" }` loads
the package in that directory, which must declare the namespace. A package's
declarations and `metadata` are visible to the packages that import it, and
its rules apply to them (see Policy rules).

Declare explicit shape roots independently of service operations and resources
with `exports` under `[model]`:

```toml
[model]
exports = ["RenderPlan", "example.shared#Settings"]
```

Names must resolve
to declared types in the package or its imports; unknown or ambiguous roots are
errors. The compiler lowers their full dependency closure into every selected
service's IR, so document and native model outputs can use unattached shapes.
Roots are sorted and deduplicated. Audience projection removes internal roots
and their unreachable dependencies; public roots cannot reference internal types.
An export adds no route, operation, or resource. Packages still declare a real
service, which may have no operations. See [JSON Schema export](../json-schema.md).

## Operation intent

An operation's `///` documentation can explain when to choose it with two
ordinary Markdown sections. Put them after the summary so references and SDK
method documentation open with the guidance:

```cru
/// Reads one item.
///
/// ## Use when
///
/// You know the item's identifier.
///
/// ## Don't use when
///
/// You need several items; use [ListItems].
readonly operation GetItem { http GET "/item" }
```

Use the exact plain headings `## Use when` and `## Don't use when`, outside
lists, block quotes, and code blocks. CommonMark's equivalent level-two setext
heading also works. Each section continues to the next top-level level-one or
level-two heading, including any level-three subheadings. Sections without
guidance text (a divider alone, for example) are absent; repeated sections
concatenate in source order. Other headings and prose
remain ordinary documentation. Inline formatting in the section title does not
declare intent; formatting, lists, code and links in its body are preserved.
Extraction removes blank boundary lines while preserving content indentation,
trailing spaces and line endings. The original comment's winning reference-link
definitions used by a section precede its extracted text, preserving targets and
titles even when the section contains duplicate definitions or an unclosed fence.

The compiler records these sections in `Operation::intent`; it keeps the complete
original Markdown in `Operation::docs`. This is a documentation convention, with
no new language syntax or validity requirement. The reference's
[`intent` metadata](../docs.md#operation-intent) lets consumers present the
guidance separately. Projects can opt into the warning-default
[`intent.operations` policy](../api-policy.md#operation-intent).

## Lexical structure

- **Whitespace and newlines** separate tokens and carry no meaning.
- **Comments.** `//` runs to the end of the line and is ignored. `///` is
  documentation: consecutive `///` lines are Markdown attached to the next
  declaration, member, enum value, rule, step or example.
- **Doc links.** In documentation, `[Name]` links to a declaration of the
  package or its imports, and `[Name.member]` to a member of a structure,
  union or error, a value of an enum, or a member of an operation's input
  (else its output): `[CreateApiKey]`, `[City.name]`, `[Color.RED]`,
  `[GetCity.cityId]`. The collapsed `[Name][]` and the full
  `[the city call][GetCity]` link the same way. A label is a capitalised
  identifier with an optional `.member`; other bracketed text (`[1]`,
  `[optional]`) is prose, brackets in code are code, and a `[Name]: url`
  definition in the same comment makes `[Name]` an ordinary link. A doc
  link that names nothing is an error at its label (decision 80); to
  write brackets that are not a link, escape them (`\[TODO]`) or use a code
  span. A prelude type (`[String]`) and a rule are accepted and render as
  their names. A declaration whose name starts with a lowercase letter
  cannot be linked, since `[lowercase]` is prose; the language server
  refuses a rename to such a name while doc links name the declaration.
- **Identifiers.** A letter or `_`, then letters, digits, `_`, or `-`
  between two letters or digits (`date-time`). The name of a declaration,
  member or URI label cannot contain `-`. Keywords are contextual:
  `operation`, `input` and the rest are ordinary identifiers outside the
  position where they introduce something.
- **Strings.** Double-quoted with `\"`, `\\`, `\n`, `\t`, `\r` and
  `\u{XXXX}` escapes (hex digits only).
- **Byte-order mark.** A leading BOM is whitespace.
- **Numbers.** Optional `-`, digits, optional fraction and exponent. `1..5`
  is two integers around `..`, never a float.
- **Punctuation.** `{ } ( ) [ ] , ; : ? = . .. -> <- @ $ *` and the
  comparison operators `== != < <= > >=`.

## Grammar

EBNF. `{ x }` is zero or more, `[ x ]` optional, `|` alternation. `;` and
`,` are accepted between any two list elements and between body entries
but are never required.

```ebnf
file        = { item } ;
item        = [ doc ] { annotation } { modifier } declaration ;
modifier    = "readonly" | "idempotent" | "anonymous" | "strict" | "internal"
            | "sensitive" | "sparse" | "clearable" ;
                                                           (* each position checks its own;
                                                              "public" is the deprecated
                                                              spelling of "anonymous" *)

declaration = service | resource | operation | structure | union | enum
            | error | scalar | list | map | metadata | rule | template
            | except | migration | protocol | conversion | scope | role ;

annotation  = "@" ident [ "(" [ arg { "," arg } [ "," ] ] ")" ] ;
arg         = [ ( ident ":" ) | ( string "=" ) ] value ;
value       = string | number | ident | "[" [ value { "," value } ] "]"
            | "{" [ field { "," field } ] "}" ;
field       = ( ident | string ) ":" value ;

service     = "service" ident "{" { clause } "}" ;
                 (* clauses: version, versionHeader "Header-Name",
                    unversioned (oldest | required), title, protocol, auth, paginated(..),
                    operations, resources, errors, notFound Error, errorDocs "URL",
                    roles [..] [custom] [direct], scopes [..], principals Enum *)
protocol    = "protocol" ident "{" { clause } "}" ;
clause      = ident ( "(" args ")" | "{" { clause } "}" | value ) { flag } ;
flag        = "custom" | "direct" ;                       (* after `roles [..]` only *)

resource    = "resource" ident [ "in" ident ] "{" { resource_entry } "}" ;
                 (* modifier: internal. Annotations on a resource:
                    @authorizationName("name") and the documentation notes
                    @deprecated, @since, @unstable, @externalDocs *)
resource_entry = [ doc ] { annotation } { entry_modifier } ( "id" | "property" )
                 ident [ "?" ] ":" type_ref [ "as" ident ]
               | permission_entry ;
                 (* `?` on a property, `as` on an identifier: its name in views *)
entry_modifier = "readonly" | "immutable" | "writeonly" ;
                 (* properties only; `immutable writeonly` is the one combination *)
permission_entry = [ doc ] { annotation } [ "internal" ] "permission" ident "=" string ;
                 (* annotations: @permissionOnly, @notGrantable, @aliasOf(symbol),
                    @deprecated, @since *)

operation   = "operation" ident [ role ident [ "collection" ] ] "{" { op_entry } "}" ;
                 (* modifiers: readonly, idempotent, anonymous, internal *)
role        = ident ;          (* creates | puts | reads | updates | deletes | lists | on;
                                  lowering reports any other word; collection follows on *)
op_entry    = http | clause_call | body | errors | example | requirement ;
http        = "http" ident string [ "->" number ] ;
clause_call = ident "(" args ")" ;                         (* paginated(..) *)
body        = [ doc ] { modifier } ( ( "input" | "output" ) "{" { member } "}"
            | ( "input" | "output" ) "stream" ident ) ; (* input streams parse but are unsupported *)
errors      = "errors" "[" ident { "," ident } "]" ;
example     = [ doc ] "example" string "{" { example_part } "}" ;
example_part = ( "input" | "output" ) value | "error" ident value ;
requirement = [ doc ] "requires" ( "none"
                                 | "pending" "because" string
                                 | ident [ "on" req_target ] [ "when" condition ] [ "by" "handler" ] )
            | [ doc ] "filters" ident "on" ident ;
                 (* `none` and `pending` are never a permission's symbol. The
                    `///` of `requires none` is the reader-facing reason every
                    output prints after "Requires no permission."; that of
                    `requires pending` reaches the server audience only *)
req_target  = ident [ "(" binding { "," binding } ")" ] ;
binding     = [ ident ":" ] ( "*" | "$" ident | dotted ) ;
                 (* an unnamed binding binds the resource's own identifier *)
condition   = cond_and { "or" cond_and } ;
cond_and    = cond_not { "and" cond_not } ;
cond_not    = "not" cond_not | cond_atom ;
cond_atom   = "(" condition ")" | "has" dotted | dotted "==" value | dotted "in" value ;
                 (* values: strings, numbers, true, false; `in` takes a list.
                    `has` or `not` before `.`, `==` or `in [` starts a member
                    path: a member may be named `has` *)
permission_value = segment { ":" segment } ;   (* the string of a permission entry *)
segment     = lower { lower | upper | digit } { "-" ( lower | digit ) { lower | upper | digit } } ;

structure   = "structure" ident [ "for" ident { "," ident } ] "{" { member } "}" ;
                 (* `for A, B`: one view of several resources (decision 34j) *)
union       = "union" ident "{" { member } "}" ;
error       = "error" ident "{" { error_entry } "}" ;
error_entry = "status" number
              | "retryable" [ "throttling" ] [ "reasons" "[" ident { "," ident } [ "," ] "]" ]
              | member ;

member      = [ doc ] { annotation } { modifier } ( include | all | elided | field_member ) ;
                                                           (* modifiers: internal, sensitive, clearable *)
include     = "include" ident ;
all         = "$" "*" ;          (* in a `for` view only *)
elided      = "$" ident [ "as" ident ] [ "?" ] ;
field_member = ident [ "?" ] [ ":" type_ref ] [ "=" value ] ;   (* no type: unit union arm *)

type_ref    = ident [ constraints ] ;
constraints = "{" { constraint } "}" ;
constraint  = ident [ range | value ] ;   (* length 1..100, range 0.., pattern "..", unique,
                                           format date-time, mediaType "image/png" *)
range       = [ number ] ".." [ number ] ;

scalar      = scalar_kind ident [ constraints ] ;
scalar_kind = "string" | "boolean" | "byte" | "short" | "integer" | "long"
            | "float" | "double" | "bigInteger" | "bigDecimal"
            | "timestamp" | "blob" | "document" ;
list        = "list" ident ":" ident [ constraints ] ;   (* constraints are the list's *)
map         = "map" ident ":" ident "->" ident [ constraints ] ;
                 (* modifiers: internal, sensitive, sparse. A `sparse` list or map
                    allows null elements or values; the default is dense *)
enum        = "enum" ident [ ":" ident ] "{" { enum_value } "}" ;
enum_value  = [ doc ] { annotation } { modifier } ident [ "=" value ] ;
                         (* modifier: internal; value: a string, or a number in an integer enum *)

metadata    = "metadata" ident "on" target { "," target } [ ":" meta_type ]
              [ "conflicts" ident { "," ident } ]
              [ "retention" ( "source" | "runtime" ) ] ;   (* default runtime *)
target      = ident [ ident ] ;                            (* operation | enum value *)
meta_type   = "enum" "{" { enum_value } "}" | type_ref ;

template    = "template" ident "{" { op_entry } "}" ;

rule        = "rule" ident { ident } "{" { rule_clause } "}" ;   (* strict, exceptable, advice *)
rule_clause = "every" kind [ "where" expr ] { "must" expr }
            | "no" kind [ "where" expr ] ;
kind        = ident { ident } ;                            (* input member *)
expr        = and_expr { "or" and_expr } ;
and_expr    = not_expr { "and" not_expr } ;
not_expr    = "not" not_expr | atom ;
atom        = "(" expr ")"
            | "has" "one" "of" ref { "," ref }
            | "has" ref
            | "addresses" ident
            | path [ "is" ident { ident } | operator value ] ; (* bare path: a flag;
                                                              is inline primitive *)
operator    = "==" | "!=" | "<" | "<=" | ">" | ">=" | "in"
            | "startsWith" | "endsWith" | "matches" | "contains" ;
ref         = "@" ident | ident ;
path        = ref { "." ident } ;

except      = "except" ident "for" ident "because" string ;

migration   = "migration" string "from" string "{" { step } "}" ;
step        = [ doc ] ( rename | require | add | move | reshape | remove
                      | narrow | behavior | sunset | retype ) ;
rename      = "rename" dotted "->" ident ;
require     = "require" dotted ( "default" value | hook ) ;
add         = "add" dotted [ ident ] "downgrade" ident [ "{" { ident "<-" ident } "}" ] ;
move        = "move" ident "from" ident string ;
reshape     = "reshape" dotted [ "{" ident { "," ident } "}" ] "->" ident hook ;
remove      = "remove" ( "operation" | "role" | "scope" ) ident ;
narrow      = "narrow" "role" ident ;
behavior    = "behavior" dotted ;
sunset      = "sunset" string ;
retype      = "retype" dotted "->" ident [ hook ] ;
hook        = "by" [ "async" ] "hook" ;
dotted      = ident { "." ident } ;

conversion  = "conversion" ident "->" ident hook ;

scope       = "scope" ident "=" string "on" ( ident [ "(" "*" ")" ] | "service" ) ;
                 (* modifier: internal; annotations: @deprecated, @since *)
role        = "role" ident "=" string "{" { role_entry } "}" ;
                 (* modifier: internal; annotations: @deprecated, @since *)
role_entry  = "at" "[" names "]"                          (* scopes; one entry, required *)
            | "includes" "[" names "]"                    (* other roles *)
            | [ doc ] "grants" ident "[" grant "]" [ "by" "service" ]
            | "holders" "[" names "]"                     (* values of the principals enum *)
            | "assignedBy" "[" names "]" ;                (* roles *)
grant       = names | "*" [ "except" "[" names "]" ] ;
names       = ident { "," ident } ;
```

`clearable` marks an optional member of an operation input, including a
resource property included as `clearable $description?`. For example:

```cru
operation UpdateNote {
    input {
        clearable description?: string
    }
}
```

For this member, absence leaves the value unchanged, JSON `null` clears it,
and a value sets it. The member's own type never admits null. The modifier
is refused on required or defaulted members, outputs, errors, headers,
URI path labels, query parameters, `@token` members, union arms and raw
string, enum or blob `@payload` members. JSON document, structure and union
payloads can be
clearable. Client and server generators must support the `clearable`
capability. The Rust server supports
it; Rust client generation remains unsupported. JSON Schema and OpenAPI
exports use `x-crucible-clearable: true` to distinguish clear-by-null from
ordinary optional null, which is accepted and read as absent. Docs and
describe exports carry the flag without a capability gate (decision 34i).

## Checks

Beyond the grammar, the compiler refuses a model that breaks the rules in
[decisions.md](decisions.md); one run reports every problem. The HTTP
rules of decision 35c (labels, query and header targets, header names,
bodiless responses, one payload, unique routes) and the checks on
pagination members, examples and name collisions run on the IR in
`crucible_ir::validate`. So do
the limits on recursive shapes, which are otherwise allowed (a
structure or union may reach itself through its members): a cycle must
pass through a structure or union, not lists and maps alone, and a value
must be finite, so a structure needs a way back to itself that is not all
required members, and a union a member that does not lead back, or leads
back only through a list, map or optional member. The
language's own checks include:

- a binding appears only where its part of the message exists (`@query`
  in an input; `@header` and `@payload` in an input, output or error), and
  a member has one binding;
- `@token` marks at most one input member, an optional string;
- map keys are strings or string enums;
- each constraint applies to its type and is given once, and a `pattern`
  must be runnable;
- defaults fit the member's type and constraints; an enum default names a
  value's symbol;
- enum value names, and integer enum values, are unique;
- `@sender("Name", signature: member)` is on an operation, which is
  `anonymous` and holds no resource lifecycle role, and `member` is an input
  member bound with `@header` (decision 81; checked in
  `crucible_ir::validate`);
- a metadata declaration is checked once (targets, conflicts, retention,
  value type, no built-in annotation's name) and each use's value against
  its type. Modifier names such as `sensitive`, `internal` and `clearable`
  remain available as custom metadata names; `@name` and a bare modifier
  are distinct;
- resources: the parent is a resource with no cycle, identifier names are
  unique across the chain, a property's name differs from every identifier
  the resource has (inherited ones too) and from its other properties,
  identifiers are strings or string enums and take no keyword or `?`, only
  `readonly`, `immutable`, `writeonly` and `immutable writeonly` apply to a
  property, and an identifier's `as` spelling is unique among the names the
  resource's own views show;
- internal resources (decision 83): `internal` is the one modifier a resource
  takes. A resource that is not `internal` has no entry of an internal type
  and no `internal` parent, and an operation that is not `internal` is bound
  to no `internal` resource. A public resource can have internal operations
  in any lifecycle role. The external audience keeps the resource and
  omits those operations and their lifecycle slots;
- `$name` names one of the resource's own identifiers or properties, or an
  inherited identifier; an ancestor's properties are not inherited;
- a view `for A, B` is lowered against `A`, and each `$name` again against `B`:
  the members must be identical, and `$*` shows what every resource declares;
- `$*` appears once, only in a `for` view, and an entry it includes is
  named again only as `$name?` after it, which loosens it for that view;
- property mutability (decision 34a): an `updates` input does not bind a
  `readonly` or `immutable` property, a `creates` or `puts` input does not
  bind a `readonly` one, some `creates`, `puts` or `on .. collection` input
  binds every `immutable` property, a view or output never shows a `writeonly` one,
  and `@mutability` on a member that binds a property agrees with its
  keyword. Bindings under `@query` and the inputs of `reads`, `lists`,
  `deletes` and `on` operations are not writes;
- roles: each lifecycle role is held once per resource, instance roles
  bind every identifier and collection roles only the parent's, and a
  role's implied keyword is not contradicted;
- service, operation, error and example clauses, list entries, object
  keys and annotations are given once; a service declares its version.
- permissions ([permissions.md](../permissions.md) §5, checks 1-18): they
  run on the IR in `crucible_ir::validate::permissions`, and each
  diagnostic starts with its code
  (`permissions.undeclared` and the like), for the operations and
  resources the service does not reach too, unless another service of the
  package reaches them. A resource that declares permissions declares an
  identifier of its own (`permissions.identifier`), so `*` never binds a
  parent's. A resource's permission symbols
  and values are unique, `none` and `pending` are no symbol, values follow `permission_value` and do not
  differ only in case, and authorization names are lowerCamelCase and
  unique; a permission is in one tier (`internal`, `@permissionOnly`,
  `@notGrantable`), and a `@permissionOnly` one is required by nothing;
  an alias is `@deprecated`, names one primary of its resource and tier, and
  is never required; a `@permissionTypes` enum is unique and of the
  service's own package, every value is
  the authorization name of a resource with permissions, and every
  resource with grantable permissions is a value or excluded;
  a public value of the enum names no `internal` resource;
  `requires p on R` names a permission `R` declares; only an `internal`
  operation may name an `internal` `R`, in `requires` or `filters`
  (`permissions.internal-resource`); an `anonymous` operation
  declares no requirement, `requires none` and `requires pending` stand
  alone, and a pending reason is nonempty; every identifier of the target
  is bound once, by a member of the identifier's own type (a different
  string type with the same constraints is a warning), `$x` names an
  identifier the input binds, `*` binds only the resource's own
  identifier, and no binding passes through a list or map;
  a path through an optional member or union arm is guarded by `when`,
  which reads input members (`has` may test a list or map member, nothing
  reads into one) and compares like with like (a number of the
  member's own type; never a `bigInteger` or `bigDecimal`); a clause
  clients see (its permission, operation and service are not `internal`)
  binds and tests no `internal` member and compares with no `internal`
  enum value (`permissions.internal-member`); `filters`
  appears once, on a `lists` or `on .. collection` operation, and names a
  permission of the resource the operation is bound to, the one the
  listing returns; `by handler`
  takes no bindings or `when`; `@authorizationName` is given once, on a
  resource that declares permissions; the service's `notFound` error is an error of
  its own package, a client error with status 404
  (`permissions.not-found-error`), and without one a requirement needs
  `crucible.errors` imported (`permissions.not-found`); and once a service declares any permission,
  every authenticated operation declares `requires`, `filters`, `requires
  none` or `requires pending` (`permissions.undeclared`).

Warnings never withhold the IR. Permissions add these: a public
permission nothing requires (`permissions.unrequired`), each `requires
pending` with its reason (`permissions.pending`), `when has x` on a member
that is always present, a `filters` beside a `requires` on the same
resource, an operation that declares a 404 error besides the
service's not-found error (`permissions.second-not-found`), and a
clause on the operation's own resource or an ancestor that binds one of
its identifiers from another member than the operation is bound by, with
no clause checking the bound instance (`permissions.other-instance`): the
check would authorize an instance the handler does not load. An input
member that binds another permissioned resource's identifier that no
requirement covers is *advice* (`permissions.unchecked-reference`). The
compiler also warns about a plain member
whose name is a resource identifier or property ("did you mean
`$name`?", decision 33), a property that is neither `readonly` nor
`immutable` and that no `updates`, `puts` or instance `on` input binds
(declare it `immutable`, or `readonly` when nothing writes it, or an
identifier's `as id` for a `property id` that repeats it; decision 34a), a
`for` view used as a member type in a writing input, which binds nothing, a
resource with `reads`, `lists` or `creates` operations whose outputs show
none of its properties, a structure without `for` that restates a
resource's identifier and a property (decision 34h), an operation attached
to a resource the service does not reach, a member constraint that loosens its type's (it replaces
it, so `length ..40` on a `1..100` type drops the minimum), and a `///`
comment that documents nothing. A `[Name]` doc link that names nothing is
an error, not a warning (decision 80).

## Permissions

A resource lists the permissions it accepts; an operation says what it
requires and on which resource. Crucible never decides: the service's
`Authorizer` does ([permissions.md](../permissions.md)). Permissions are
declared in `.cru`.

```
resource Inbox in Workspace {
    id inboxId: InboxId
    /// Send, reply and forward from this address.
    permission mailSend = "mail:send"
    /// Renamed to `mail:send`.
    @deprecated @aliasOf(mailSend)
    permission emailSend = "email:send"
}

operation SendMessage on Message collection {
    http POST "/v1/workspaces/{workspaceId}/inboxes/{inboxId}/messages"
    requires mailSend on Inbox
    /// The rendered wording is what the recipient reads.
    requires read on Template(content.template.templateId) when has content.template
    input { $workspaceId; $inboxId; content: MessageContent }
}
```

- **Values and names.** The symbol (`mailSend`) is what generated code
  calls it; the value (`"mail:send"`) is its identity in grants, always
  written, compared case-sensitively. A resource's authorization name is
  its shape name in lowerCamelCase (`ApiKey` is `apiKey`) unless
  `@authorizationName("..")` says otherwise; the pair (name, value)
  identifies a permission in grants and audit records.
- **Tiers.** `internal permission` reaches the server only;
  `@permissionOnly` is required by no operation (a policy checks it);
  `@notGrantable` is a bundle the service confers whole. `@aliasOf(p)`
  keeps a renamed permission's old value; requirements name `p`.
- **Targets.** `requires p` alone is on the operation's own resource
  (instance operations only); `on R` binds each identifier of `R` from the
  input member that binds it (`$name`); `R(*)` binds the resource's own
  identifier to every instance; `R(path)` binds it from an input member
  path; `R(id: $x)` names one. A path never crosses a list or map.
- **`$x` in a binding** names an identifier the input binds: `x` is an
  identifier of the operation's own resource (inherited ones included),
  and the binding is the input member that binds it, `$x` or its `as`
  spelling, else a member named `x`. An operation bound to no resource
  binds no identifier, so there `$x` is an error; any other member is
  bound by its path (`R(id: other)`).
- **`when`** holds the clause to the input: `has a.b` is true when the
  optional member is present or the union arm selected.
- **`filters p on R`** answers a listing with only the instances the
  caller holds `p` on; **`by handler`** declares a check the handler
  discharges; **`requires none`** says no permission is needed;
  **`requires pending because ".."`** suppresses the strict default during
  migration. Each operation with a `requires` or `filters` clause gets
  the service's not-found error in its errors, unless every clause is on a
  root resource with `*`: `crucible.errors#NotFoundException` (import
  `crucible.errors`), or the service's own, which a `requires pending`
  operation gets too.
- **`notFound E`** in the service designates the service's own 404, `E`,
  for a service with errors of its own that cannot import
  `crucible.errors`. `E` is an `error` of the package with `status 404`;
  its members are the service's (the runtime asks the service's
  `not_found_factory` to build it, and handlers answer a genuine miss with
  the same constructor), and every response carrying it is sent with
  `Cache-Control: no-store`.

  ```
  service Pigeon {
      version "2026-08-01"
      protocol json
      auth bearer
      notFound ResourceNotFoundException
      errors [AccessDeniedException, InternalServerException, ValidationException]
  }
  ```
- **`@permissionTypes(exclude: [R])`** on the hand-written enum of
  resource types a grant names checks it against the resources both ways.

The IR carries them as `Service::permissions`, `Service::permission_types`,
`Service::not_found` and `Operation::requirements` (permissions.md §6.1). Removing a
permission or alias, changing a value or an authorization name, and moving
a permission to `internal` are breaking changes to the release guard;
adding a requirement is reported as an authorization change.

## Roles

A role is a named set of permissions, bound at a scope; the model declares
both once, and the catalogue reaches generated code, the reference and the
compatibility checks from that one declaration ([roles.md](../roles.md)).
Roles are a layer over permissions: `requires` is unchanged. Crucible stores
no binding; the service does.

```
service Leyline {
    principals PrincipalType
    scopes [organization, allGraphs, graph]
    roles [owner, graphReader, graphAdmin]
}

/// The organization itself.
scope organization = "organization" on Organization
/// Every graph in the organization, including graphs created later.
scope allGraphs = "allGraphs" on Graph(*)
scope graph = "graph" on Graph

role owner = "owner" {
    at [organization]
    holders [USER]
    assignedBy [owner]
    grants Organization [*]
}
role graphReader = "graphReader" { at [allGraphs, graph]; grants Graph [read] }
role graphAdmin = "graphAdmin" {
    at [allGraphs, graph]
    includes [graphReader]
    grants Graph [* except [read]]
    /// The history of a graph this binding covers, while the graph is live.
    grants GraphHistory [read] by service
}
```

- **Scopes.** `on R` is one instance of `R`, `on R(*)` every instance of
  `R` under one parent (those created later too), `on service` the whole
  service. The string is the scope's value in stored bindings, written as
  a permission value is.
- **Coverage.** A binding at a scope instance covers that resource and
  everything beneath it along `in`. `R(*)` is covered by its parent and by
  a `(*)` scope on `R`, never by a scope on one `R`.
- **Grants.** `grants R [p, q]` names permissions of `R` by symbol;
  `[*]` is every permission of `R` that is not `@permissionOnly` (nor an
  alias), expanded when the model compiles; `[* except [..]]` leaves some
  out. `includes [r]` adds what `r` grants; inclusion is acyclic. A grant
  must be on a resource one of the role's scopes covers, included grants
  too, or it is `roles.unreachable-grant`.
- **`by service`** marks a grant the service decides through a relationship
  the resources do not have; it is exempt from reachability, and its `///`
  says when it applies.
- **`holders`** names values of the service's `principals` enum: who may
  hold the role (absent: anyone). **`assignedBy`** names the roles whose
  holders alone may grant or revoke it (absent: whoever the binding
  operation admits).
- **The service lists them.** `roles [..]` and `scopes [..]` are the
  catalogue and its order; a declaration no service lists is a warning.
  `custom` says customers may define more roles at runtime; `direct` says
  the service also grants permissions outside roles. Either turns off
  `roles.ungranted`: a permission an operation requires that no role
  grants.
- **Tiers.** An `internal` role or scope is server-only. A public role may
  grant internal permissions: clients see the role without those grants.
  A public role names no internal scope, assigner or holder, and a public
  scope is on no internal resource (`roles.internal`).
- **`@roleTypes`** and **`@scopeTypes`** on a hand-written string enum
  check it against the role (scope) values both ways, as `@permissionTypes`
  checks resource types.
- **`assigns`** says what an operation that can change who holds a role
  assigns, beside its `requires` clauses:

  ```
  operation PutRoleBinding on Organization {
      requires roleBindingManage
      assigns role at Organization
      input { $organizationId; principal: Name; role: Role; scope: RoleScopeType }
  }
  operation RevokeRoleBinding on Organization {
      requires roleBindingManage
      /// The role revoked is the stored binding's.
      assigns loaded at Organization
      input { $organizationId; principal: Name; scope: RoleScopeType }
  }
  readonly operation CountHolders on Organization {
      requires roleBindingRead
      assigns none because "it counts the holders of a role and writes no binding"
      input { $organizationId; role: Role }
  }
  ```

  `assigns <member> at <target>` names the input member path (through
  structures, never a list element) holding the roles granted: a value of
  the `@roleTypes` enum or a list of them. `assigns loaded at <target>`
  says the roles are the stored binding's, which a revocation reads. The
  target is a `requires` target (`R`, `R(path)`, `R(id: $x)`): the
  resource instance the binding is written at or within; the binding's
  own scope instance is a request value, which the handler names. Either
  is an obligation the handler discharges with `roles::assign` before
  writing, checking each role against `assignedBy`
  ([framework.md](../framework.md#roles)); a success that leaves it open
  fails. A replacement passes the roles it removes and the roles it adds.
  `assigns none because ".."` says the operation matches a trigger below
  but writes no binding. `loaded` and `none because` are the clause's own
  words; an operation has one `assigns` clause.
- **`roles.unassigned`**: an operation whose input carries a `@roleTypes`
  value (a member of that enum, a list of it, a map with it as key or
  value, at any depth), or
  that `creates`, `puts`, `updates` or `deletes` a resource with a
  property holding one, declares one of the three. A new binding grant or
  revocation cannot skip the check.

The other refusals: `roles.include-cycle`, `roles.unknown-scope`,
`roles.unknown-role`, `roles.unknown-holder`, `roles.unknown-assigner`,
`roles.duplicate-value` (two roles, or two scopes, with one value),
`roles.value`, `roles.grant` (a name the resource does not declare, an
alias, an `except` naming what `*` leaves out), `roles.at` (a role with no
scope), `roles.scope` (a scope on a resource the service does not reach),
`roles.principals`, `roles.types` and `roles.assigns` (an `assigns`
member that holds no role values or that the input lacks, a target that is
not a resource of the service or binds an identifier the input lacks, an
empty reason, a second clause, or `assigns` in a service without roles).
One compile reports all of them.

The IR carries the catalogue as `Service::roles`, `Service::role_scopes`
and `Service::role_settings`; each role holds what it declares and its
effective grants (`Role::effective`, `Role::by_service`), settled once by
`crucible_ir::roles::settle`, which also answers coverage
(`crucible_ir::roles::covers`). `Operation::assigns` (`Assigns::Roles {
roles, at, docs }` or `Assigns::None { reason, docs }`) is the clause;
client projections drop it.

Against a frozen release, a removed role or scope, a changed value, or a
role that grants less, binds at fewer scopes or admits fewer holders is a
breaking change; a role that grants more is a warning
([API policy](../api-policy.md#comparing-contracts)). A migration declares
the breaking ones:

```
migration "2026-11-01" from "2026-09-04" {
    /// Writing graphs moves to `graphEditor`.
    narrow role graphWriter
    remove role legacyViewer
    remove scope allHistories
}
```

`remove role r` and `remove scope s` name a role or scope of the release
whose value no role (scope) of the model has now, and declare that its
stored bindings no longer match, with its SDK constant when the symbol is
gone too. A symbol kept under a new value is a constant that now sends
another value: the step does not declare that, an exception does.
`narrow role r` names one whose value still names a role that grants
less, binds at fewer scopes, admits fewer holders or leaves a grant to the
service, and declares that. A role that includes a narrowed one narrows
too and needs its own step. Roles are not versioned, so these steps convert
nothing: a binding means the same at every version the server serves.

## Release header

A service can name the header that carries its release and declare what a
request without that header gets:

```cru
service Example {
    version "v1"
    protocol json
    versionHeader "Example-Version"
    unversioned required
}
```

`versionHeader` defaults to `Crucible-Version`. Its value is an RFC 9110
token of at most 64 bytes. Names compare without case; documentation keeps
the spelling given. HTTP framing and hop-by-hop names, runtime-owned names,
browser-forbidden names and the `sec-`, `proxy-` and `access-control-`
prefixes are refused. It cannot reuse a modelled `@header` binding,
including a sender's signature header. Built-in reservations include
`x-amz-content-sha256` (client content-digest middleware), `allow` (method
refusals), `crucible-stream` (response streaming), and the explorer security
headers `cross-origin-resource-policy`, `content-security-policy`,
`x-content-type-options` and `referrer-policy`. There is no alias for the
default name.

`unversioned` accepts `oldest` (the default) or `required`. `oldest` serves
the oldest supported release; `required` specifies HTTP 400 for a request
without a release. Sender-signed operations keep their exemption: a request
without a release uses the current one.

Both settings are frozen in release snapshots. Every served projection
uses the working model's settings. Changing the header name, except its
case, or changing `oldest` to `required` is a `compatibility.protocol`
break; changing `required` to `oldest` is compatible. A breaking change
needs a compatibility exception; no migration step covers these settings.

Descriptions, API references, upgrade guides, OpenAPI and HTTP request
snippets describe these clauses. Server, SDK and service CLI generation
currently refuse a non-default header name or `unversioned required` as
unsupported target capabilities. The clauses do not yet configure runtime
behaviour.

## Retryable error reasons

Use `retryable reasons` to share an error shape between transient and permanent
failures. The list names variants of the string enum on the error's
`@errorReason` member. Clients compare the decoded reason to those variants'
wire values. The list must contain at least one variant. Each name may appear once.

```cru
error Conflict {
    status 409
    retryable reasons [CONCURRENT_MODIFICATION, WRITE_OUTCOME_UNKNOWN]
    @errorReason
    reason?: ConflictReason
}

enum ConflictReason {
    CONCURRENT_MODIFICATION = "concurrentModification"
    WRITE_OUTCOME_UNKNOWN = "writeOutcomeUnknown"
    INVALID_STATE = "invalidState"
}
```

Rust, TypeScript, and Python apply non-throttling rules to retry-safe calls.
Add `throttling` before `reasons` to make matching reasons eligible on unsafe
operations too.
A shape accepts one `retryable` declaration. Use the bare declaration for
shape-wide retryability. Clients return unlisted reasons as typed errors.
Client generators without selective retry support report an unsupported capability.

## Error documentation

Declare a documentation base on the service and explicitly designate the
string-enum member that gives an error its reason:

```cru
service Example {
    version "v1"
    protocol json
    errorDocs "https://docs.example.test/errors"
    errors [AccessDenied]
}

error AccessDenied {
    status 403
    message: string
    @errorReason
    reason?: AccessReason
}

enum AccessReason {
    MISSING_GRANT = "missingGrant"
    EXPIRED = "expired"
}
```

The base is an absolute HTTP or HTTPS URL with a host. Credentials, queries,
fragments, whitespace, controls, bidirectional formatting characters, backslashes
and invalid percent escapes are refused. Trailing slashes are removed.

The error-code page is `BASE/CODE`; a known reason page is
`BASE/CODE/reason-VALUE`. `CODE` is the error's wire code and `VALUE` is the
literal enum wire value. Each component uses uppercase UTF-8 percent escapes;
ASCII letters, digits, hyphen, underscore and tilde remain literal. The fixed
`reason-` prefix preserves empty and dot-only reasons as path components.

`@errorReason` takes no arguments and applies to at most one member of an error.
Its target must be a string enum. It works with ordinary body, header and enum
payload bindings. A member named `reason` has no special role without the
annotation. The bundled `ValidationException.reason` is designated explicitly.

Descriptions list designated reasons even without a base. With a base, SDK errors
select a static reason page for a known effective value. An absent reason applies
its model default, including an empty-string default. Without a known default,
absence uses the code page, as do explicit null and future values. An ordinary
body containing only JSON whitespace (space, TAB, CR and LF) is absent, matching
the shared wire reader. Other blank characters are malformed JSON bodies. JSON
payloads must be syntactically valid JSON, then pass their declared type's validation.
A document payload accepts any JSON value. An absent body omits the payload member;
an explicit JSON `null` preserves it. Malformed JSON payloads keep the
code page; raw string, enum and blob payloads retain their byte semantics. Unknown
error identities have no documentation URL. External
outputs omit internal reason values. Whole definitions shown in frozen release
history retain their frozen designation; a member named `reason` in an older
release does not acquire a role from a newer bundled definition. Documentation
metadata changes no error wire
field and requires no wire migration. See [API references](../docs.md#error-documentation-urls)
and the client guides for [Rust](../clients/rust.md#models-and-errors),
[TypeScript](../clients/typescript.md#models-and-errors),
[Python](../clients/python.md#models-and-precision), [Go](../clients/go.md#models-and-errors),
[Java](../clients/java.md#models-and-errors), [Kotlin](../clients/kotlin.md#models-and-errors),
[C#](../clients/csharp.md#models-and-errors), [Swift](../clients/swift.md),
[Dart](../clients/dart.md), [PHP](../clients/php.md), [Ruby](../clients/ruby.md),
[C++](../clients/cpp.md#error-documentation), [C](../clients/c.md#error-documentation)
and [R](../clients/r.md#error-documentation).

## Anonymous operations

`auth bearer` on the service applies to every operation. `anonymous` before
`operation` opts one out: it takes no credential, anyone may call it, and
there is no caller to authorize, so it declares no requirement.

```
anonymous readonly operation Health {
    http GET "/health"
    output { ok: boolean }
}
```

`anonymous` says nothing about who sees the operation; `internal` does. An
`anonymous internal operation` is open to any caller and still left out of
the external contract, as every internal operation is. A rule reads the
modifier as `where anonymous`.

`public` is the deprecated spelling of `anonymous`: it read as the opposite
of `internal`. Until the next minor release it is accepted on an operation,
in a rule condition and in a metadata key's `conflicts`, with the same
meaning and a `deprecated.public` warning at each use. The formatter writes
the modifier as `anonymous`, and the language server offers the replacement
at each warning.

## Sender-signed operations

A webhook receiver is called by a third party, not by the service's
clients, and the caller proves itself with a signature it computes over
the request. `@sender` says so (decision 81):

```
@sender("Stripe", signature: signature)
anonymous operation RecordStripeEvent {
    http POST "/v1/payment-events/stripe"
    input {
        @header("Stripe-Signature")
        signature: StripeSignature
        @payload
        event: StripeEventBody
    }
}
```

The first argument names the sender as the documentation should;
`signature` names the input member, bound with `@header`, that carries
the signature. The operation must be `anonymous`: the sender holds no
credential of this service. The IR carries `Operation::sender`. The API
reference says who calls the operation and which header to verify, and
asks no `Authorization` or `Crucible-Version` header of it; client SDKs,
the service CLI and MCP tools leave it out, and the server serves a
request to it that names no release at the current one. Adding `@sender`
to a released operation is a `compatibility.sdk` break: every SDK drops
it, and the types only it reached. The handler verifies the
signature: how (HMAC, a published public key) is the sender's, and
belongs in the operation's documentation.

## Role templates

A `template` declares what every operation of a role carries, once, in the
service or in a standards package:

```
template lists {
    paginated(inputToken: nextToken, outputToken: nextToken, pageSize: maxResults)
    input {
        @query
        nextToken?: NextToken
        @query
        maxResults?: MaxResults
    }
    output { nextToken?: NextToken }
}
```

Each operation whose role is `lists` gets the `paginated` arguments, the
`errors`, and the `input` and `output` members after its own (an operation
with no body of that side gets one). The operation adds what is its own:
`paginated(items: graphs)`. Restating a template's member or a `paginated`
key is an error, so the standard cannot drift. A role has one template; only
`input`, `output`, `errors` and `paginated` belong in one. The members are
lowered where they are written, so a problem in one is reported in the
template, and a rule can tell them with `template`.

## Policy rules

A `rule` is a check every compile applies to the package's model; an
`except` excuses one violation, with a reason ([decisions.md](decisions.md),
45-47). Rules run on the lowered model once it compiles without errors, and
look at the elements the compiled package declares. Rules written in
`policy/` read as the package's standards:

```
/// Every operation is charged to one request-rate class.
rule Classified strict {
    every operation
    must has @operationClass
}

/// Only a control-plane write needs to say it works while suspended.
rule SuspensionOnlyOnControlWrite strict {
    every operation where has @permittedWhileSuspended
    must @operationClass == controlWrite
}

except NoDocument for CypherValue because "Cypher parameters are open JSON; the service bounds their size."
```

A clause is `every <kind> [where <condition>] must <condition> ...`, where
each `must` is a requirement, or `no <kind> [where <condition>]`, which
forbids what it matches. A violation prints the rule's `///` text, the
element, and the `must` it failed, at the element's declaration.

**Levels.** `strict`: a violation fails the compile and no package can except
it. No level: it fails the compile, and the package that declares the rule
may except it. `exceptable`: as no level, and a package that imports the rule
may except it too. `advice`: a violation is advice and never fails the
compile; it has nothing to except.

**Exceptions.** `except Rule for Name because "reason"` names a shape, an
operation or a resource; for an operation it also covers the members of its
input and output. It is recorded in the compiled model
(`Service::exceptions`, in the JSON as `exceptions`) and shown by reports. An
exception that excuses no violation is an error, so a fix removes its entry;
so is one with a blank reason, an unknown rule, a strict or advice rule, or a
rule the package may not except.

**Kinds.** `service`, `resource`, `operation`, `error`, `structure`, `union`,
`enum`, `list`, `map`, `string`, `boolean`, `number`, `byte`, `short`,
`integer`, `long`, `float`, `double`, `bigInteger`, `bigDecimal`,
`timestamp`, `blob`, `document`, `shape` (any of the shape kinds), `member`,
`input member` and `output member`. `string` and `number` include the string
and integer enums; `enum` is both. A member is a member of a structure, union,
list (`member`), or map (`key`, `value`).

**Conditions.** Joined with `and`, `or`, `not` and parentheses. Each kind
has the ones that apply to it, and a rule that uses another is an error.

| Condition | On | Meaning |
|---|---|---|
| `documented` | every kind | has non-blank `///` documentation |
| `internal` | shapes, operations, members, resources | the modifier is present |
| `sensitive` | shapes, operations, members | the modifier is present |
| `readonly`, `idempotent`, `anonymous`, `paginated` | operation | the modifier or clause is present (`public`, deprecated, reads as `anonymous`) |
| `enum`, `referenced` | shapes | an enum; something reaches it (an operation, a resource entry, metadata, `include`) |
| `optional`, `required`, `template` | members | the member is optional, required, or came from a role template |
| `addresses R` | operation | bound to resource `R` or one below it |
| `name`, `role` | any, operation | the element's name; its role word (`reads`, `lists`, ...) |
| `http.method`, `http.uri`, `http.status` | operation | the HTTP binding, the URI as written |
| `type` | members | the target shape's name; `type is string`, `type is inline primitive` |
| `type.length.max`, `type.range.min`, ... | members | the member's effective constraints |
| `length.max`, `range.min`, `pattern` | strings, numbers, lists, maps, blobs | the shape's constraints |
| `has length`, `has range`, `has pattern` | the same, and members | the constraint is present |
| `has member name` | structure, union, error, resource | the type has a member of that name; a resource's identifiers and properties count |
| `input has member name`, `output has member name` | operation | the operation's input or output structure has that member; an operation with no body has none |
| `input contains sensitive`, `output ...` | operation | the body reaches a sensitive member or shape |
| `@key`, `has @key`, `@key == value` | any element the key is declared `on` | metadata, including `retention source` keys |
| `has @token`, `@query`, `@header`, `@payload`, `@deprecated` | members (`@deprecated`: any element) | the built-in annotation is present |
| `has one of @a, @b` | | any of the keys is present |

Operators: `==`, `!=`, `in [a, b]`, `<`, `<=`, `>`, `>=` on numbers, and
`startsWith`, `endsWith`, `contains` and `matches` (a regular expression) on
strings. A word on the right (`controlRead`, `GET`) compares as a string; an
enum key is checked against its values. A shape no operation reaches was
never lowered, so a condition that needs more than its name, kind,
documentation and `referenced` skips it (`has member` included). `has member`
on any other kind, or `input has member` on anything but an operation, is an
error in the rule.

Every condition is checked when the rule is read: an unknown key, a value the
key does not have, or an operator its value cannot take is an error in the
rule, not a rule that silently matches nothing.

## Semantics, briefly

The meaning of each construct is in [decisions.md](decisions.md): members
are required unless marked `?` (20), inputs and outputs are anonymous (25),
resources, roles and representations (31-34i), protocols and families
(35-35d), metadata (43), rules, templates and exceptions (45-47f),
migrations (51-59).

## In the editor

`crucible-lsp` explains each keyword, built-in type, constraint and
built-in annotation on hover from one table, `KEYWORDS` in
`crates/crucible-lsp/src/hover/keywords.rs`, written from this reference and
[decisions.md](decisions.md). Change it with them: its test parses every
example in it and hovers the word it explains.
