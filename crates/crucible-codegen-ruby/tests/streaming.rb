# frozen_string_literal: true
require 'streams_client'

Runtime = Streams::Runtime
ENDPOINT = ENV.fetch('CRUCIBLE_STREAM_TEST_ENDPOINT')

def client(name, **options)
  Streams::StreamsClient.new(Runtime::ClientConfig.new(endpoint: "#{ENDPOINT}/#{name}",
    token: -> { 'test-token' }, middleware: [->(request) { request.with(headers: request.headers.merge('x-fixture' => 'yes')) }],
    max_attempts: 2, base_delay: 0, **options))
end

def raises(type)
  yield
  raise "Expected #{type}"
rescue type => error
  error
end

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

sdk = client('post')
sdk.publish(Streams::PublishInput.new(topic: 'test')) do |events|
  raise 'Opening metadata lost' unless events.metadata.status == 200 && events.metadata.headers['x-request-id'] == 'fixture'
  first, second = events.to_a
  raise 'Missing modeled values' unless first.is_a?(Streams::Progress::ReadyVariant) && first.value == 'first' &&
    second.is_a?(Streams::Progress::UpdateVariant) && second.value.text == 'second'
end
sdk.close

%w[opening gzip gzip-members gzip-padding deflate raw-deflate].each do |name|
  sdk = client(name, max_attempts: 1)
  error = raises(Streams::WorkFailed) { sdk.watch }
  raise 'Modeled opening error lost' unless error.metadata.status == 503 && error.message == 'open failed' && error.reason.value == 'broken'
  sdk.close
end
%w[oversized-error gzip-truncated-member].each do |name|
  sdk = client(name, max_attempts: 1, max_stream_event_bytes: 256)
  error = raises(Streams::StreamsException) { sdk.watch }
  raise 'Invalid error lost headers or exposed its prefix' unless error.metadata.status == 503 &&
    error.metadata.name == 'WorkFailed' && error.message != 'open failed'
  sdk.close
end

%w[retry retry-truncated-opening].each do |name|
  sdk = client(name)
  raise 'Retry failed' unless sdk.watch { |events| events.to_a }.size == 1
  sdk.close
end

class CustomTransport
  attr_reader :opened

  def initialize
    @native = Runtime::NetHttpTransport.new
    @opened = 0
  end

  def open_stream(request, scope:)
    @opened += 1
    @native.open_stream(request, scope: scope)
  end

  def send_request(*, **) = raise('Unexpected unary request')
  def close = @native.close
end

transport = CustomTransport.new
sdk = client('custom', transport: transport)
raise 'Custom transport bypassed' unless sdk.watch { |events| events.to_a }.size == 1 && transport.opened == 1
sdk.close
transport.close

sdk = client('late')
error = raises(Streams::HeaderFailure) { sdk.watch { |events| events.to_a } }
raise 'Late field decoded as a header' unless error.reason.value == 'broken' && error.metadata.status == 409
sdk.close

%w[bad-profile encoded-success duplicate-json interrupted].each do |name|
  sdk = client(name)
  raises(Runtime::StreamProtocolError) { sdk.watch { |events| events.to_a } }
  sdk.close
end

sdk = client('close-before')
sdk.watch.close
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
sdk = client('cancel-mid')
timer = nil
raises(Runtime::CancelledError) do
  sdk.watch(cancellation: token) do |events|
    events.each { timer ||= Thread.new { sleep(0.05); token.cancel } }
  end
end
timer.join
sdk.close

sdk = client('deadline', timeout: 0.5)
raises(Runtime::DeadlineError) { sdk.watch { |events| events.to_a } }
sdk.close
puts 'Ruby native response streaming passed'
