# frozen_string_literal: true
require 'socket'
require 'streams_client'

Runtime = Streams::Runtime
ENDPOINT = ENV.fetch('CRUCIBLE_STREAM_TEST_ENDPOINT')

def client(name, **options)
  Streams::StreamsClient.new(Runtime::ClientConfig.new(endpoint: "#{ENDPOINT}/#{name}",
    token: -> { 'test-token' }, middleware: [->(request) { request.with(headers: request.headers.merge('x-fixture' => 'yes', 'accept-encoding' => 'gzip')) }],
    max_attempts: 2, base_delay: 0, **options))
end

def raises(type)
  yield
  raise "Expected #{type}"
rescue type => error
  error
end

[255, 1024.0].each do |limit|
  error = raises(ArgumentError) { Runtime::ClientConfig.new(max_stream_event_bytes: limit) }
  raise 'Wrong stream size limit diagnostic' unless error.message == 'Stream byte limit must be at least 256'
end
raise 'Minimum stream size limit was rejected' unless Runtime::ClientConfig.new(max_stream_event_bytes: 256).max_stream_event_bytes == 256

vectors = JSON.parse(File.read(ENV.fetch('CRUCIBLE_STREAM_VECTORS'))).fetch('cases')
vectors.each do |vector|
  sdk = client(vector.fetch('name'), max_stream_event_bytes: vector.fetch('limit', 1024 * 1024))
  items = []
  failure = nil
  begin
    sdk.watch { |events| events.each { |item| items << item } }
  rescue Runtime::StreamProtocolError => error
    failure = error
  ensure
    sdk.close
  end
  raise "Wrong outcome for #{vector['name']}: #{failure}" unless failure.nil? == vector.fetch('valid')
  raise "Wrong item count for #{vector['name']}" unless items.size == vector.fetch('items')
  raise 'Leaked bad JSON' if failure&.message&.include?('private')
  if vector.fetch('name') == 'unknown-union'
    raise 'Unknown union not preserved' unless items.first.is_a?(Streams::Progress::Unknown) && items.first.name == 'future'
  end
end

sdk = client('post', headers: {'Accept-Encoding' => 'gzip'})
sdk.publish(Streams::PublishInput.new(topic: 'test', accept: 'text/event-stream; crucible-stream=1')) do |events|
  raise 'Opening metadata lost' unless events.metadata.status == 200 && events.metadata.headers['x-request-id'] == 'fixture'
  first, second = events.to_a
  raise 'Missing modeled values' unless first.is_a?(Streams::Progress::ReadyVariant) && first.value == 'first' &&
    second.is_a?(Streams::Progress::UpdateVariant) && second.value.text == 'second'
  error = raises(IOError) { events.to_a }
  raise 'Wrong reuse error' unless error.message == 'Response stream has already been consumed'
end
sdk.close

%w[opening gzip gzip-members gzip-padding deflate raw-deflate].each do |name|
  sdk = client(name, max_attempts: 1)
  error = raises(Streams::WorkFailed) { sdk.watch }
  raise 'Modeled opening error lost' unless error.metadata.status == 503 && error.message == 'open failed' && error.reason.value == 'broken'
  sdk.close
end
%w[oversized-error oversized-wire-error gzip-partial-header gzip-truncated-member deflate-trailing raw-deflate-trailing].each do |name|
  sdk = client(name, max_attempts: 1, max_stream_event_bytes: 256)
  error = raises(Streams::StreamsException) { sdk.watch }
  raise 'Invalid error lost headers or exposed its prefix' unless error.metadata.status == 503 &&
    error.metadata.name == 'WorkFailed' && error.message != 'open failed'
  sdk.close
end
sdk = client('oversized-payload', max_attempts: 1, max_stream_event_bytes: 256)
error = raises(Streams::StreamsException) { sdk.watch }
raise 'Discarded response manufactured a modeled payload' unless error.instance_of?(Streams::StreamsException) &&
  error.metadata.name == 'BlobFailure' && error.metadata.status == 451
sdk.close
sdk = client('unsafe-oversized', max_stream_event_bytes: 256)
error = raises(Streams::StreamsException) { sdk.publish(Streams::PublishInput.new(topic: 'test')) }
raise 'Unsafe POST inferred a throttling identity' unless error.metadata.status == 429 &&
  error.metadata.name == 'UnknownError' && !error.metadata.throttling
sdk.close
sdk = client('retry-throttle-header', max_stream_event_bytes: 256)
raise 'Authoritative throttling identity lost' unless sdk.publish(Streams::PublishInput.new(topic: 'test'), &:to_a).size == 1
sdk.close

%w[retry retry-truncated-opening].each do |name|
  sdk = client(name)
  raise 'Retry failed' unless sdk.watch { |events| events.to_a }.size == 1
  sdk.close
end
sdk = client('retry-after-truncated-opening')
wait = Runtime::CallScope.instance_method(:wait)
delay = nil
sentinel = Class.new(StandardError)
Runtime::CallScope.define_method(:wait) do |seconds|
  if seconds > 1
    delay = seconds
    raise sentinel
  end
  wait.bind_call(self, seconds)
end
begin
  raises(sentinel) { sdk.watch }
  raise 'Retry did not use the opening Retry-After' unless delay == 60
ensure
  Runtime::CallScope.define_method(:wait, wait)
  sdk.close
end

class CustomTransport
  attr_reader :opened

  def initialize
    @native = Runtime::NetHttpTransport.new
    @opened = 0
  end

  def open_stream(request, scope:)
    raise 'Non-identity encoding reached the transport' unless request.headers['accept-encoding'] == 'identity'
    @opened += 1
    @native.open_stream(request, scope: scope)
  end

  def send_request(*, **) = raise('Unexpected unary request')
  def close = @native.close
end

transport = CustomTransport.new
sdk = client('custom', transport: transport, headers: {'Accept-Encoding' => 'gzip'})
raise 'Custom transport bypassed' unless sdk.watch { |events| events.to_a }.size == 1 && transport.opened == 1
sdk.close
transport.close

bad_body = Object.new
def bad_body.metadata = Runtime::HttpResponse.new(200)
closed = 0
bad_body.define_singleton_method(:close) do
  closed += 1
  raise Runtime::NetworkError, 'cleanup failed'
end
bad_transport = Object.new
opened = 0
bad_transport.define_singleton_method(:open_stream) do |_, scope:|
  opened += 1
  bad_body
end
sdk = client('unread-profile', transport: bad_transport)
raises(Runtime::StreamProtocolError) { sdk.watch }
raise 'Rejected successful headers retried or skipped cleanup' unless opened == 1 && closed == 1
sdk.close

unary_transport = Object.new
def unary_transport.send_request(*, **) = raise('Unexpected unary request')
def unary_transport.close; end
sdk = client('unsupported-transport', transport: unary_transport)
error = raises(ArgumentError) { sdk.watch }
raise 'Missing streaming capability diagnostic' unless error.message.include?('open_stream(request, scope:)')
sdk.close

sdk = client('late')
error = raises(Streams::HeaderFailure) { sdk.watch { |events| events.to_a } }
raise 'Late field decoded as a header' unless error.reason.value == 'broken' && error.metadata.status == 409
sdk.close

%w[bad-profile duplicate-profile unsupported-charset malformed-profile encoded-success].each do |name|
  sdk = client(name)
  raises(Runtime::StreamProtocolError) { sdk.watch }
  sdk.close
end
%w[duplicate-json interrupted interrupted-after-terminal duplicate-set late-invalid-field].each do |name|
  sdk = client(name)
  raises(Runtime::StreamProtocolError) { sdk.watch { |events| events.to_a } }
  sdk.close
end

sdk = client('large-set')
raise 'Large set did not decode' unless sdk.watch(&:first).value.labels.size == 20000
sdk.close
sdk = client('large-document')
raise 'Large document did not decode' unless sdk.watch(&:first).value.documents.first.value.size == 400_000
sdk.close
sdk = client('quoted-profile')
raise 'Valid quoted parameter was rejected' unless sdk.watch(&:to_a).size == 1
sdk.close
sdk = client('crlf-over-limit', max_stream_event_bytes: 256)
raises(Runtime::StreamProtocolError) { sdk.watch(&:first) }
sdk.close
sdk = client('cr-at-limit', max_stream_event_bytes: 256)
raise 'Lone CR at limit was rejected' unless sdk.watch(&:first).is_a?(Streams::Progress::ReadyVariant)
sdk.close
sdk = client('terminal-cr-at-limit', max_stream_event_bytes: 256)
raise 'Terminal ending in a lone CR was lost' unless sdk.watch(&:to_a).empty?
sdk.close

# Force the worker to publish its final error after the consumer's empty
# observation, without relying on thread scheduling.
queue = Queue.new
queue.define_singleton_method(:empty?) do
  empty = super()
  if empty && !closed?
    self << Runtime::NetworkError.new('truncated')
    close
  end
  empty
end
body = Runtime::NetHttpStream.allocate
body.instance_variable_set(:@events, queue)
body.instance_variable_set(:@scope, Runtime::CallScope.new(1, nil))
raises(Runtime::NetworkError) { body.send(:receive) }

[false, true].each do |close_in_predicate|
  TCPServer.open('127.0.0.1', 0) do |listener|
    transport = Runtime::NetHttpTransport.new
    request = Runtime::HttpRequest.new(url: "http://127.0.0.1:#{listener.addr[1]}/events", method: 'GET')
    shutdown = Queue.new
    token = if close_in_predicate
      Runtime::CancellationToken.new do
        next false if shutdown.empty?
        transport.close
        true
      end
    end
    expected = token ? Runtime::CancelledError : IOError
    opening = Thread.new do
      raises(expected) { transport.open_stream(request, scope: Runtime::CallScope.new(5, token)) }
    end
    socket = listener.accept
    begin
      socket.gets("\r\n\r\n")
      token ? shutdown << true : transport.close
      opening.value
      raise 'Closing the transport left the opening socket open' unless socket.read(1).nil?
    ensure
      socket.close
    end
  end
end

sdk = client('close-before')
sdk.watch.close
sdk.close
sentinel = Class.new(StandardError)
sdk = client('block-exit-before')
raises(sentinel) { sdk.watch { raise sentinel } }
sdk.close
sdk = client('close-mid')
sdk.watch do |events|
  events.each do |item|
    raise 'First item did not flush' unless item.value == 'first'
    break
  end
end
sdk.close

token = Runtime::CancellationToken.new
sdk = client('cancel-before')
events = sdk.watch(cancellation: token)
token.cancel
raises(Runtime::CancelledError) { events.to_a }
sdk.close

token = Runtime::CancellationToken.new
sdk = client('cancel-idle')
events = sdk.watch(cancellation: token)
token.cancel
raise 'Cancellation left the idle connection open' unless Net::HTTP.get_response(URI("#{ENDPOINT}/cancel-idle-observed")).code == '204'
events.close
sdk.close

token = Runtime::CancellationToken.new
sdk = client('cancel-mid')
timer = nil
raises(Runtime::CancelledError) do
  sdk.watch(cancellation: token) do |events|
    events.each { timer ||= Thread.new { sleep(0.05); token.cancel } }
  end
end
timer.join
sdk.close

token = Runtime::CancellationToken.new
sdk = client('cancel-buffered')
raises(Runtime::CancelledError) { sdk.watch(cancellation: token) { |events| events.each { token.cancel } } }
sdk.close
clock = Runtime::CallScope.method(:now)
offset = 0
Runtime::CallScope.define_singleton_method(:now) { clock.call + offset }
begin
  sdk = client('deadline-buffered')
  raises(Runtime::DeadlineError) { sdk.watch { |events| events.each { offset = 31 } } }
  raise 'Deadline expired before the first item' unless offset == 31
  sdk.close
ensure
  Runtime::CallScope.define_singleton_method(:now, clock)
end

sdk = client('deadline', timeout: 0.5)
raises(Runtime::DeadlineError) { sdk.watch { |events| events.to_a } }
sdk.close
puts 'Ruby native response streaming passed'
