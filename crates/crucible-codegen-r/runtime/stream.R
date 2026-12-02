.crucible_stream_protocol <- function(message) {
  stop(.crucible_condition('crucible_stream_protocol', message))
}

.crucible_stream_lease <- function(pointer) {
  base::force(pointer)
  unsubscribe <- list()
  close <- function() {
    if (!is.null(pointer)) {
      .Call(C_crucible_stream_close, pointer)
      pointer <<- NULL
      for (remove in unsubscribe) remove()
      unsubscribe <<- list()
    }
    invisible(NULL)
  }
  list(close = close, active = function() !is.null(pointer),
    register = function(add) { unsubscribe[[length(unsubscribe) + 1L]] <<- add(close) },
    read = function(scope) {
      repeat {
        scope$check()
        if (is.null(pointer)) return(raw())
        value <- .Call(C_crucible_stream_poll, pointer)
        scope$check()
        if (is.null(value)) {
          Sys.sleep(min(.01, scope$remaining()))
        } else if (is.character(value)) {
          stop(.crucible_condition('crucible_network', value))
        } else if (identical(value, FALSE)) {
          .crucible_stream_protocol('Opening headers exceed the byte limit')
        } else return(value)
      }
    })
}

.crucible_stream_profile <- function(headers) {
  value <- headers[['content-type']]
  # Quoted parameters may contain semicolons. Tokenize before examining names.
  pattern <- '^([^;]+)((?:;[ \t]*[!#$%&\'*+.^_`|~0-9A-Za-z-]+[ \t]*=[ \t]*(?:"(?:[^"\\\\]|\\\\.)*"|[!#$%&\'*+.^_`|~0-9A-Za-z-]+)[ \t]*)*)$'
  match <- if (is.null(value)) character() else regmatches(value, regexec(pattern, value, perl = TRUE))[[1L]]
  if (!length(match) || tolower(trimws(match[2L])) != 'text/event-stream') {
    .crucible_stream_protocol('Unsupported media type or response stream profile')
  }
  parameter <- ';[ \t]*([!#$%&\'*+.^_`|~0-9A-Za-z-]+)[ \t]*=[ \t]*("(?:[^"\\\\]|\\\\.)*"|[!#$%&\'*+.^_`|~0-9A-Za-z-]+)'
  parts <- regmatches(match[3L], base::gregexpr(parameter, match[3L], perl = TRUE))[[1L]]
  keys <- tolower(sub(parameter, '\\1', parts, perl = TRUE))
  values <- sub(parameter, '\\2', parts, perl = TRUE)
  values <- sub('^"(.*)"$', '\\1', values)
  values <- gsub('\\\\(.)', '\\1', values, perl = TRUE)
  names(values) <- keys
  if (anyDuplicated(keys) || !identical(unname(values['crucible-stream']), '1') ||
      ('charset' %in% keys && tolower(values[['charset']]) != 'utf-8')) {
    .crucible_stream_protocol('Unsupported media type or response stream profile')
  }
  encoding <- headers[['content-encoding']]
  if (!is.null(encoding) && tolower(encoding) != 'identity') {
    .crucible_stream_protocol('Unsupported response stream content encoding')
  }
}

.crucible_open_stream <- function(request, scope, limit) {
  # Explicit identity encoding keeps byte accounting independent of inflation.
  request$headers[['accept-encoding']] <- 'identity'
  wire_headers <- vapply(names(request$headers), function(name) {
    value <- request$headers[[name]]
    if (value == '') paste0(name, ';') else paste0(name, ': ', value)
  }, '')
  if (is.null(request$headers[['expect']])) wire_headers <- c(wire_headers, 'Expect:')
  timeout <- min(2147483647, max(1, ceiling(scope$remaining() * 1000) + 25))
  lease <- .crucible_stream_lease(.Call(C_crucible_stream_open, enc2utf8(request$url), request$method,
    enc2utf8(wire_headers), request$body, timeout))
  retained <- FALSE
  on.exit(if (!retained) lease$close(), add = TRUE)
  opening <- lease$read(scope)
  if (!is.list(opening)) stop(.crucible_condition('crucible_network', 'Missing HTTP response headers'))
  status <- opening[[1L]]
  parsed <- tryCatch(curl::parse_headers_list(opening[[2L]]),
    error = function(e) .crucible_stream_protocol('Malformed opening headers'))
  headers <- list()
  for (index in seq_along(parsed)) {
    key <- names(parsed)[index]
    headers[[key]] <- if (is.null(headers[[key]])) parsed[[index]] else paste(headers[[key]], parsed[[index]], sep = ', ')
  }
  headers <- tryCatch(.crucible_headers(headers),
    error = function(e) .crucible_stream_protocol('Malformed opening headers'))
  if (status >= 200L && status < 300L) {
    .crucible_stream_profile(headers)
    retained <- TRUE
    return(list(status = status, headers = headers, lease = lease))
  }

  response <- list(status = status, headers = headers, body = raw(), body_discarded = TRUE)
  encoding <- headers[['content-encoding']]
  if (!is.null(encoding) && tolower(encoding) != 'identity') return(response)
  chunks <- tryCatch({
    parts <- list()
    bytes <- 0
    repeat {
      chunk <- lease$read(scope)
      if (!length(chunk)) break
      bytes <- bytes + length(chunk)
      if (bytes > limit) return(response)
      parts[[length(parts) + 1L]] <- chunk
    }
    parts
  }, crucible_network = function(error) {
    error$retry_after <- headers[['retry-after']]
    stop(error)
  })
  response$body <- if (length(chunks)) unlist(chunks, use.names = FALSE) else raw()
  response$body_discarded <- FALSE
  response
}

.crucible_stream_frames <- function(read, limit) {
  base::force(read)
  base::force(limit)
  lf <- as.raw(10L)
  cr <- as.raw(13L)
  bom <- as.raw(c(239L, 187L, 191L))
  chunk <- raw()
  offset <- 1L
  delimiters <- integer()
  line_end <- 1L
  first <- TRUE
  pending_cr <- FALSE
  cr_size <- 0
  refill <- function() {
    chunk <<- read()
    delimiters <<- base::which(chunk == lf | chunk == cr)
    line_end <<- 1L
    offset <<- 1L
    length(chunk) > 0L
  }
  function(terminal) {
    size <- 0
    pieces <- list()
    event <- ''
    data <- list()
    repeat {
      if (offset > length(chunk) && !refill()) {
        if (size) .crucible_stream_protocol('Incomplete response stream frame')
        if (!terminal) .crucible_stream_protocol('EOF without a response stream terminal')
        return(NULL)
      }
      if (pending_cr) {
        pending_cr <<- FALSE
        if (chunk[offset] == lf) {
          if (cr_size + 1 > limit) .crucible_stream_protocol('Response stream frame exceeds the byte limit')
          if (size) size <- size + 1
          line_end <<- line_end + 1L
          offset <<- offset + 1L
          next
        }
      }
      if (terminal) .crucible_stream_protocol('Bytes after response stream terminal')

      line_finished <- line_end <= length(delimiters)
      end <- if (line_finished) delimiters[line_end] else length(chunk) + 1L
      size <- size + end - offset + line_finished
      if (size > limit) .crucible_stream_protocol('Response stream frame exceeds the byte limit')
      if (end > offset) pieces[[length(pieces) + 1L]] <- chunk[base::seq.int(offset, end - 1L)]
      offset <<- end + line_finished
      if (!line_finished) next

      line_end <<- line_end + 1L
      pending_cr <<- chunk[end] == cr
      cr_size <<- size
      line <- if (length(pieces)) unlist(pieces, use.names = FALSE) else raw()
      pieces <- list()
      if (first) {
        first <<- FALSE
        if (length(line) >= 3L && identical(line[1:3], bom)) line <- line[-(1:3)]
      }
      if (!length(line)) {
        if (length(data)) {
          # Only an exact-limit CR needs lookahead before a frame can be
          # exposed. In all other cases CR can dispatch without waiting for LF.
          if (pending_cr && size == limit && (offset <= length(chunk) || refill()) && chunk[offset] == lf) {
            .crucible_stream_protocol('Response stream frame exceeds the byte limit')
          }
          return(list(event = event, data = paste(unlist(data, use.names = FALSE), collapse = '\n')))
        }
        if (!event %in% c('', 'message')) .crucible_stream_protocol('Response stream control without data')
        event <- ''
        size <- 0
        next
      }

      # R strings cannot store NUL. For framing it acts like any other C0
      # character, and a literal control in JSON will still fail JSON parsing.
      line[line == as.raw(0L)] <- as.raw(1L)
      text <- rawToChar(line)
      Encoding(text) <- 'UTF-8'
      if (!validUTF8(text)) .crucible_stream_protocol('Invalid UTF-8 in response stream')
      colon <- regexpr(':', text, fixed = TRUE)[1L]
      key <- if (colon < 0L) text else substr(text, 1L, colon - 1L)
      if (!key %in% c('data', 'event')) next
      value <- if (colon < 0L) '' else substring(text, colon + 1L)
      if (startsWith(value, ' ')) value <- substring(value, 2L)
      if (key == 'data') data[[length(data) + 1L]] <- value else event <- value
    }
  }
}

.crucible_stream_decode <- function(expr, message) {
  tryCatch(expr, error = function(e) {
    if (inherits(e, c('crucible_deadline', 'crucible_cancelled'))) stop(e)
    .crucible_stream_protocol(message)
  })
}

.crucible_stream_error <- function(op, fields, headers) {
  if (!.crucible_is_object(fields)) .crucible_stream_protocol('Invalid response stream error envelope')
  name <- .crucible_error_text(fields[['type']])
  status <- fields[['status']]
  body <- fields[['error']]
  if (is.null(name) || !nzchar(name) ||
      !inherits(status, 'crucible_number') || !grepl('^[45][0-9]{2}$', as.character(status)) ||
      !.crucible_is_object(body)) .crucible_stream_protocol('Invalid response stream error envelope')
  status <- as.integer(as.character(status))
  target <- .crucible_error_target(op, name, status)
  model <- if (!is.null(target)) {
    # A terminal envelope carries all members as document values.
    .crucible_stream_decode(.crucible_codec(body, target), 'Invalid modeled response stream error')
  }
  .crucible_service_condition(target, name, .crucible_error_text(body[['message']]),
    status, headers, headers[['x-request-id']], model)
}

.crucible_stream_finalize <- function(stream) stream$close()

.crucible_response_stream <- function(op, response, scope, limit, cancellation, register) {
  lease <- response$lease
  headers <- response$headers
  frame <- .crucible_stream_frames(function() lease$read(scope), limit)
  result <- new.env(parent = emptyenv())
  result$metadata <- list(status = response$status, headers = headers, request_id = headers[['x-request-id']])
  finished <- FALSE
  result$close <- function() { finished <<- TRUE; lease$close() }
  lease$register(register)
  listener <- attr(cancellation, 'crucible_on_cancel', exact = TRUE)
  if (!is.null(listener)) lease$register(listener)
  base::reg.finalizer(result, .crucible_stream_finalize)
  reading <- FALSE
  result$next_item <- function() {
    if (finished) return(NULL)
    if (reading) stop('Response stream is already being read', call. = FALSE)
    reading <<- TRUE
    keep <- FALSE
    on.exit({
      reading <<- FALSE
      if (!keep) { finished <<- TRUE; lease$close() }
    }, add = TRUE)
    # An explicit token cancellation closes the socket immediately. Check it
    # even if the handle is already gone so the caller sees the cancellation.
    if (!is.null(cancellation)) cancellation$check()
    if (!lease$active()) return(NULL)
    scope$check()
    terminal <- FALSE
    late <- NULL
    repeat {
      value <- frame(terminal)
      scope$check()
      if (is.null(value)) {
        if (!is.null(late)) stop(late)
        return(NULL)
      }
      data <- .crucible_stream_decode(.crucible_json_parse(value$data, scope$check), 'Malformed JSON in response stream')
      if (value$event %in% c('', 'message')) {
        if (is.null(data)) .crucible_stream_protocol('Null response stream item')
        item <- .crucible_stream_decode(.crucible_codec(data, op$output), 'Invalid response stream item')
        scope$check()
        keep <- TRUE
        return(item)
      }
      if (value$event == 'crucible.error') {
        late <- .crucible_stream_error(op, data, headers)
      } else if (value$event == 'crucible.complete') {
        if (!.crucible_is_object(data) || length(data)) .crucible_stream_protocol('Invalid response stream completion')
      } else .crucible_stream_protocol('Unknown response stream event')
      terminal <- TRUE
    }
  }
  result
}

.crucible_streaming <- list(open = .crucible_open_stream, iterator = .crucible_response_stream)
