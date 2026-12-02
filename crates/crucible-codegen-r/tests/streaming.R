args <- commandArgs(TRUE)
library(streams.client, lib.loc = args[1L])
docs <- args[2L] == 'docs'

read_error <- function(expr, type, expected_message = NULL) {
  result <- tryCatch(expr, error = identity)
  if (!inherits(result, type)) {
    details <- if (inherits(result, 'error')) conditionMessage(result) else capture.output(print(result))
    stop('Expected ', type, ', got ', paste(class(result), collapse = '/'), ' ', paste(details, collapse = ' '))
  }
  if (!is.null(expected_message)) stopifnot(identical(conditionMessage(result), expected_message))
  result
}

config <- function(endpoint, ...) client_config(endpoint = endpoint,
  token = function() 'stream-token', middleware = list(function(request) {
    request$headers[['x-stream-middleware']] <- 'yes'
    request
  }), headers = list(accept = 'application/json'), base_delay = 0, ...)
raw_url <- Sys.getenv('R_STREAM_PROFILE')
profile_client <- function(name, limit = 1048576L) {
  StreamsClient(config(paste0(raw_url, '/', name), max_stream_event_bytes = limit))
}
vectors <- jsonlite::fromJSON(Sys.getenv('R_STREAM_VECTORS'), simplifyVector = FALSE)$cases
for (vector in vectors) {
  limit <- if (is.null(vector$limit)) 1048576L else vector$limit
  client <- profile_client(vector$name, limit)
  stream <- client$watch()
  stopifnot(identical(stream$metadata$status, 200L), identical(stream$metadata$request_id, 'profile-fixture'))
  items <- list()
  failure <- NULL
  repeat {
    value <- tryCatch(stream$next_item(), error = identity)
    if (is.null(value)) break
    if (inherits(value, 'error')) { failure <- value; break }
    stopifnot(inherits(value, 'Progress'))
    items[[length(items) + 1L]] <- value
  }
  if (length(items) != vector$items || is.null(failure) != vector$valid ||
      (!vector$valid && !inherits(failure, 'crucible_stream_protocol'))) {
    stop('Profile vector ', vector$name, ' delivered ', length(items), ' items, error ',
      if (is.null(failure)) 'none' else paste(class(failure)[1L], conditionMessage(failure)))
  }
  if (!is.null(failure)) stopifnot(!grepl('private', conditionMessage(failure)))
  if (vector$name == 'unknown-union') stopifnot(identical(items[[1L]]$member, 'future'), identical(items[[1L]]$value$x, 'y'))
  if (vector$name == 'multiline-cr') stopifnot(identical(items[[1L]]$value, 'caf\u00e9'))
  stopifnot(is.null(stream$next_item()))
  stream$close()
  client$close()
}

with_profile <- function(name, f, limit = 1048576L) {
  client <- profile_client(name, limit)
  on.exit(client$close())
  f(client)
}
with_profile('opening', function(client) {
  error <- read_error(client$watch(), 'ValidationError')
  stopifnot(identical(error$metadata$status, 400L), identical(error$model$message, 'opening failed'),
    identical(error$metadata$request_id, 'profile-fixture'))
})
with_profile('error-limit', function(client) {
  error <- read_error(client$watch(), 'crucible_service_error')
  stopifnot(is.null(error$model), identical(error$metadata$status, 400L), identical(error$metadata$name, 'ValidationError'))
}, 256L)
with_profile('discarded-throttle', function(client) {
  error <- read_error(client$publish(PublishInput(topic = 'fixture')), 'crucible_service_error')
  stopifnot(identical(error$metadata$status, 429L), identical(error$metadata$name, 'UnknownError'),
    identical(error$metadata$throttling, FALSE))
}, 256L)
with_profile('named-throttle', function(client) {
  stream <- client$publish(PublishInput(topic = 'fixture'))
  stopifnot(identical(stream$next_item()$value, 'first'), is.null(stream$next_item()))
}, 256L)
with_profile('invalid-profile', function(client) read_error(client$watch(), 'crucible_stream_protocol'))
with_profile('headers-limit', function(client) {
  read_error(client$watch(), 'crucible_stream_protocol', 'Opening headers exceed the byte limit')
})
with_profile('encoded-open', function(client) {
  read_error(client$watch(), 'crucible_stream_protocol', 'Unsupported response stream content encoding')
})
with_profile('control-without-data', function(client) {
  stream <- client$watch()
  read_error(stream$next_item(), 'crucible_stream_protocol', 'Response stream control without data')
})
with_profile('large-utf8', function(client) {
  parser_checks <- 0L
  cancel <- cancellation_token(function() {
    if (!any(vapply(sys.calls(), function(call) identical(call[[1L]], quote(.crucible_json_parse)), TRUE))) return(FALSE)
    parser_checks <<- parser_checks + 1L
    parser_checks == 3L
  })
  stream <- client$watch(cancellation = cancel)
  read_error(stream$next_item(), 'crucible_cancelled')
  stopifnot(identical(parser_checks, 3L), is.null(stream$next_item()))
})
closing <- StreamsClient(client_config(endpoint = paste0(raw_url, '/closed-middleware'),
  middleware = list(function(request) { closing$close(); request })))
read_error(closing$publish(PublishInput(topic = 'fixture')), 'error', 'Client is closed')
for (name in c('quoted-profile', 'interim', 'retry', 'retry-cut', 'post')) with_profile(name, function(client) {
  stream <- if (name == 'post') client$publish(PublishInput(topic = 'fixture', stream_accept = 'text/event-stream; q=1')) else client$watch()
  stopifnot(identical(stream$next_item()$value, 'first'), is.null(stream$next_item()))
})
with_profile('raw-cut', function(client) {
  stream <- client$watch()
  stopifnot(identical(stream$next_item()$value, 'first'))
  read_error(stream$next_item(), 'crucible_network')
})
with_profile('retryable-late', function(client) {
  stream <- client$watch()
  stopifnot(identical(stream$next_item()$value, 'first'))
  error <- read_error(stream$next_item(), 'WorkFailed')
  stopifnot(identical(error$metadata$status, 503L), identical(error$model$message, 'late'))
})
held <- StreamsClient(config(paste0(raw_url, '/held-terminal'), timeout = 2))
stream <- held$watch()
read_error(stream$next_item(), 'crucible_deadline')
held$close()
for (name in c('frame-limit', 'frame-cr-over')) with_profile(name, function(client) {
  stream <- client$watch()
  read_error(stream$next_item(), 'crucible_stream_protocol')
}, 256L)
for (name in c('frame-exact', 'frame-cr-exact')) with_profile(name, function(client) {
  stream <- client$watch()
  size <- if (name == 'frame-exact') 234L else 236L
  stopifnot(identical(nchar(stream$next_item()$value), size), is.null(stream$next_item()))
}, 256L)
with_profile('bulk', function(client) {
  stream <- client$watch()
  for (i in 0:2999) stopifnot(identical(stream$next_item()$value, as.character(i)))
  stopifnot(is.null(stream$next_item()))
})
for (name in c('header-late', 'payload-late', 'default-late')) with_profile(name, function(client) {
  type <- switch(name, 'header-late' = 'HeaderFailure', 'payload-late' = 'PayloadFailure', 'default-late' = 'DefaultEmptyReason')
  stream <- client$watch()
  error <- read_error(stream$next_item(), type)
  status <- switch(name, 'header-late' = 409L, 'payload-late' = 422L, 'default-late' = 420L)
  reason <- if (name == 'default-late') '' else 'broken'
  stopifnot(identical(error$metadata$status, status), identical(as.character(error$model$reason), reason),
    identical(error$metadata$request_id, 'profile-fixture'),
    identical('doc_url' %in% names(error$metadata), docs))
  if (docs) stopifnot(isTRUE(startsWith(error$metadata$doc_url, 'https://docs.example.test/errors/')))
})
with_profile('unknown-late', function(client) {
  stream <- client$watch()
  error <- read_error(stream$next_item(), 'crucible_service_error')
  stopifnot(identical(error$metadata$name, 'FutureError'), identical(error$metadata$status, 499L), is.null(error$model))
})
for (name in c('bad-late', 'repeated-late')) with_profile(name, function(client) {
  stream <- client$watch()
  read_error(stream$next_item(), 'crucible_stream_protocol')
})

endpoint <- Sys.getenv('R_STREAM_HTTP')
observe <- function() jsonlite::fromJSON(rawToChar(curl::curl_fetch_memory(Sys.getenv('R_STREAM_CONTROL'))$content))
await_drop <- function() {
  deadline <- proc.time()[['elapsed']] + 3
  while (observe()[2L] < drops && proc.time()[['elapsed']] < deadline) Sys.sleep(.01)
  stopifnot(isTRUE(observe()[2L] == drops))
}
client <- StreamsClient(config(endpoint, timeout = 4))
drops <- observe()[2L]
stream <- client$watch()
stopifnot(identical(stream$next_item()$value, 'first'), isTRUE(observe()[2L] == drops))
stream$close()
stream$close()
drops <- drops + 1L
await_drop()

stream <- client$publish(PublishInput(topic = 'hold'))
stopifnot(identical(stream$next_item()$value, 'first'), isTRUE(observe()[2L] == drops))
stream$close()
drops <- drops + 1L
await_drop()

stream <- client$publish(PublishInput(topic = 'ok'))
stopifnot(identical(stream$next_item()$member, 'ready'), is.null(stream$next_item()))
drops <- drops + 1L
await_drop()
stopifnot(identical(client$read()$value, 'unary'))
error <- read_error(client$publish(PublishInput(topic = 'open-fail')), 'WorkFailed')
stopifnot(identical(error$metadata$status, 503L), identical(error$model$message, 'opening failed'))
stream <- client$publish(PublishInput(topic = 'typed'))
stopifnot(identical(stream$next_item()$value, 'first'))
error <- read_error(stream$next_item(), 'WorkFailed')
stopifnot(identical(error$metadata$status, 503L), identical(error$model$message, 'step failed'))
drops <- drops + 1L
await_drop()

cancel <- cancellation_token()
cancel$cancel()
read_error(client$watch(cancellation = cancel), 'crucible_cancelled')
stopifnot(isTRUE(observe()[2L] == drops))

cancel <- cancellation_token()
stream <- client$publish(PublishInput(topic = 'pending'), cancellation = cancel)
cancel$cancel()
drops <- drops + 1L
await_drop()
read_error(stream$next_item(), 'crucible_cancelled')

cancel <- cancellation_token()
stream <- client$watch(cancellation = cancel)
stopifnot(identical(stream$next_item()$value, 'first'))
cancel$cancel()
drops <- drops + 1L
await_drop()
read_error(stream$next_item(), 'crucible_cancelled')

when <- Inf
cancel <- cancellation_token(function() proc.time()[['elapsed']] > when)
stream <- client$watch(cancellation = cancel)
stopifnot(identical(stream$next_item()$value, 'first'))
when <- proc.time()[['elapsed']] + .08
read_error(stream$next_item(), 'crucible_cancelled')
drops <- drops + 1L
await_drop()

stream <- client$publish(PublishInput(topic = 'pending'))
rm(stream)
invisible(gc())
drops <- drops + 1L
await_drop()

stream <- client$publish(PublishInput(topic = 'pending'))
client$close()
stopifnot(is.null(stream$next_item()))
drops <- drops + 1L
await_drop()

with_clock <- function(test) {
  namespace <- asNamespace('streams.client')
  name <- '.crucible_now'
  original <- get(name, namespace)
  now <- 0
  replace <- function(clock) {
    unlockBinding(name, namespace)
    assign(name, clock, namespace)
    lockBinding(name, namespace)
  }
  on.exit(replace(original))
  replace(function() now)
  test(function() now <<- now + 30)
}
with_clock(function(expire) {
  short <- StreamsClient(config(endpoint, timeout = 30))
  on.exit(short$close())
  for (consume_first in c(TRUE, FALSE)) {
    stream <- short$watch()
    if (consume_first) stopifnot(identical(stream$next_item()$value, 'first'))
    expire()
    read_error(stream$next_item(), 'crucible_deadline')
    drops <<- drops + 1L
    await_drop()
  }
})

read_error(client_config(max_stream_event_bytes = 255), 'error', 'Invalid response stream byte limit')
custom <- StreamsClient(client_config(endpoint = endpoint, transport = function(...) stop('unexpected transport use')))
stopifnot(identical(conditionMessage(read_error(custom$watch(), 'error')), 'Response streams require the default transport'))
custom$close()
cat('Installed R stream client passed shared profile vectors and native HTTP checks\n')
