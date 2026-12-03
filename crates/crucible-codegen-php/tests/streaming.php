<?php
declare(strict_types=1);

namespace Streams\Runtime {
    function hrtime(bool $asNumber = false): array|int|float
    {
        $time = \hrtime($asNumber);
        return $asNumber ? $time + ($GLOBALS['streamClockOffset'] ?? 0) : $time;
    }

    function usleep(int $microseconds): void
    {
        if (isset($GLOBALS['streamRetryProbe'])) {
            $caller = debug_backtrace(0, 2)[1];
            if (($caller['class'] ?? null) === CallScope::class && $caller['function'] === 'sleep') {
                ($GLOBALS['streamRetryProbe'])($caller['args'][0]);
            }
        }
        \usleep($microseconds);
    }
}

namespace {

use Streams\{HeaderFailure, ProgressReady, ProgressUnknownVariant, ProgressUpdate, PublishInput, StreamsClient, WorkFailed};
use Streams\Runtime\{CancellationToken, CancelledException, ClientConfig, HttpRequest, ServiceError, StreamProtocolError, TimeoutException, UnknownServiceError};
use Streams\Runtime\{CallScope, CurlTransport, HttpResponse, HttpTransport, NetworkException, StreamingHttpTransport, StreamingResponseBody};

require getenv('CRUCIBLE_STREAM_PACKAGE') . '/vendor/autoload.php';

function check(bool $condition, string $message): void
{
    if (!$condition) throw new RuntimeException($message);
}

function client(string $scenario, mixed ...$options): StreamsClient
{
    $defaults = [
        'endpoint' => getenv('CRUCIBLE_STREAM_TEST_ENDPOINT') . '/' . $scenario,
        'token' => static fn() => 'test-token',
        'middleware' => [static fn(HttpRequest $request) => $request->withHeaders(array_replace($request->headers, [
            'x-fixture' => 'yes', 'accept-encoding' => 'gzip',
        ]))],
        'maxAttempts' => 2,
        'baseDelay' => 0,
    ];
    return new StreamsClient(new ClientConfig(...array_replace($defaults, $options)));
}

function throws(string $expected, Closure $run): Throwable
{
    try { $run(); }
    catch (Throwable $error) {
        if ($error instanceof $expected) return $error;
        throw $error;
    }
    throw new RuntimeException('Expected ' . $expected);
}

$invalidLimit = throws(InvalidArgumentException::class, fn() => new ClientConfig(maxStreamEventBytes: 255));
check($invalidLimit->getMessage() === 'Stream byte limit must be at least 256', 'Wrong stream size limit diagnostic');
check((new ClientConfig(maxStreamEventBytes: 256))->maxStreamEventBytes === 256, 'Minimum stream size limit was rejected');

$vectors = json_decode(file_get_contents(getenv('CRUCIBLE_STREAM_VECTORS')), true, flags: JSON_THROW_ON_ERROR);
foreach ($vectors['cases'] as $case) {
    $sdk = client($case['name'], maxStreamEventBytes: $case['limit'] ?? 1048576);
    $items = [];
    $failure = null;
    try {
        $events = $sdk->watch();
        foreach ($events as $item) $items[] = $item;
    } catch (StreamProtocolError $error) {
        $failure = $error;
    } finally {
        if (isset($events)) $events->close();
        unset($events);
        $sdk->close();
    }
    check(($failure === null) === $case['valid'], 'Wrong outcome for ' . $case['name']);
    check(count($items) === $case['items'], 'Wrong item count for ' . $case['name']);
    check($failure === null || !str_contains($failure->getMessage(), 'private'), 'Leaked bad JSON');
    if ($case['name'] === 'unknown-union') check($items[0] instanceof ProgressUnknownVariant && $items[0]->name === 'future', 'Unknown union not preserved');
}

$sdk = client('post', headers: ['Accept-Encoding' => 'gzip']);
$events = $sdk->publish(new PublishInput(topic: 'test', accept: 'text/event-stream; crucible-stream=1'));
check($events->metadata->status === 200 && $events->metadata->headers['x-request-id'] === 'fixture', 'Opening metadata lost');
[$first, $second] = iterator_to_array($events);
check($first instanceof ProgressReady && $first->value === 'first' && $second instanceof ProgressUpdate && $second->value->text === 'second', 'Missing modeled values');
$error = throws(LogicException::class, fn() => iterator_to_array($events));
check($error->getMessage() === 'Response stream has already been consumed', 'Wrong reuse error');
$sdk->close();

foreach (['opening', 'gzip', 'gzip-members', 'gzip-padding', 'deflate', 'raw-deflate'] as $name) {
    $sdk = client($name, maxAttempts: 1);
    $error = throws(WorkFailed::class, fn() => $sdk->watch());
    check($error->metadata->status === 503 && $error->getMessage() === 'open failed' && $error->reason->value === 'broken', 'Modeled opening error lost');
    $sdk->close();
}
foreach (['oversized-error', 'oversized-wire-error', 'gzip-partial-header', 'gzip-truncated-member', 'deflate-trailing', 'raw-deflate-trailing'] as $name) {
    $sdk = client($name, maxAttempts: 1, maxStreamEventBytes: 256);
    $error = throws(ServiceError::class, fn() => $sdk->watch());
    check($error->metadata->status === 503 && $error->metadata->name === 'WorkFailed' && $error->getMessage() !== 'open failed', 'Invalid error lost headers or exposed its prefix');
    $sdk->close();
}
$sdk = client('oversized-payload', maxAttempts: 1, maxStreamEventBytes: 256);
$error = throws(UnknownServiceError::class, fn() => $sdk->watch());
check($error->metadata->name === 'BlobFailure' && $error->metadata->status === 451, 'Discarded response lost HTTP metadata');
$sdk->close();
$sdk = client('unsafe-oversized', maxStreamEventBytes: 256);
$error = throws(ServiceError::class, fn() => $sdk->publish(new PublishInput(topic: 'test')));
check($error->metadata->status === 429 && $error->metadata->name === 'UnknownError' && !$error->metadata->throttling, 'Unsafe POST inferred a throttling identity');
$sdk->close();
$sdk = client('retry-throttle-header', maxStreamEventBytes: 256);
check(count(iterator_to_array($sdk->publish(new PublishInput(topic: 'test')))) === 1, 'Authoritative throttling identity lost');
$sdk->close();
foreach (['retry', 'retry-truncated-opening'] as $name) {
    $sdk = client($name);
    check(count(iterator_to_array($sdk->watch())) === 1, 'Retry failed');
    $sdk->close();
}
$sdk = client('retry-after-truncated-opening');
$delay = null;
$sentinel = new LogicException('retry delay observed');
$GLOBALS['streamRetryProbe'] = static function (float $seconds) use (&$delay, $sentinel): never {
    $delay = $seconds;
    throw $sentinel;
};
try {
    check(throws(LogicException::class, fn() => $sdk->watch()) === $sentinel && $delay === 60.0,
        'Retry did not use the opening Retry-After');
} finally {
    unset($GLOBALS['streamRetryProbe']);
    $sdk->close();
}

$transport = new class implements StreamingHttpTransport {
    public int $opened = 0;
    private CurlTransport $native;
    public function __construct() { $this->native = new CurlTransport(); }
    public function openStream(HttpRequest $request, CallScope $scope): StreamingResponseBody
    {
        check($request->headers['accept-encoding'] === 'identity', 'Non-identity encoding reached the transport');
        $this->opened++;
        return $this->native->openStream($request, $scope);
    }
    public function send(HttpRequest $request, bool $readBody, CallScope $scope): HttpResponse
    {
        throw new LogicException('Unexpected unary request');
    }
    public function close(): void { $this->native->close(); }
};
$sdk = client('custom', transport: $transport, headers: ['Accept-Encoding' => 'gzip']);
check(count(iterator_to_array($sdk->watch())) === 1 && $transport->opened === 1, 'Custom transport bypassed');
$sdk->close();
$transport->close();

$badTransport = new class implements StreamingHttpTransport, StreamingResponseBody {
    public int $opened = 0;
    public int $closed = 0;
    public function openStream(HttpRequest $request, CallScope $scope): StreamingResponseBody
    {
        $this->opened++;
        return $this;
    }
    public function send(HttpRequest $request, bool $readBody, CallScope $scope): HttpResponse
    {
        throw new LogicException('Unexpected unary request');
    }
    public function metadata(): HttpResponse { return new HttpResponse(200); }
    public function nextChunk(): ?string { throw new LogicException('Unexpected body read'); }
    public function close(): void
    {
        $this->closed++;
        throw new NetworkException('cleanup failed');
    }
};
$sdk = client('unread-profile', transport: $badTransport);
throws(StreamProtocolError::class, fn() => $sdk->watch());
check($badTransport->opened === 1 && $badTransport->closed === 1, 'Rejected successful headers triggered a retry');
$sdk->close();

$unaryTransport = new class implements HttpTransport {
    public function send(HttpRequest $request, bool $readBody, CallScope $scope): HttpResponse
    {
        throw new LogicException('Unexpected unary request');
    }
    public function close(): void {}
};
$sdk = client('unsupported-transport', transport: $unaryTransport);
$error = throws(InvalidArgumentException::class, fn() => $sdk->watch());
check(str_contains($error->getMessage(), 'StreamingHttpTransport'), 'Missing streaming capability diagnostic');
$sdk->close();

$sdk = client('late');
$error = throws(HeaderFailure::class, fn() => iterator_to_array($sdk->watch()));
check($error->reason->value === 'broken' && $error->metadata->status === 409, 'Late field decoded as a header');
$sdk->close();

foreach (['bad-profile', 'duplicate-profile', 'unsupported-charset', 'malformed-profile', 'encoded-success'] as $name) {
    $sdk = client($name);
    throws(StreamProtocolError::class, fn() => $sdk->watch());
    $sdk->close();
}
foreach (['duplicate-json', 'interrupted', 'interrupted-after-terminal', 'duplicate-set', 'late-invalid-field'] as $name) {
    $sdk = client($name);
    throws(StreamProtocolError::class, fn() => iterator_to_array($sdk->watch()));
    $sdk->close();
}

$sdk = client('large-set');
$events = $sdk->watch();
try {
    $item = $events->getIterator()->current();
    check($item instanceof ProgressUpdate && count($item->value->labels) === 20000, 'Large set did not decode');
} finally { $events->close(); }
$sdk->close();
$sdk = client('large-document');
$events = $sdk->watch();
try {
    $item = $events->getIterator()->current();
    check($item instanceof ProgressUpdate && strlen($item->value->documents[0]->toJson()) === 800_001,
        'Large document did not decode');
} finally { $events->close(); }
$sdk->close();
$sdk = client('quoted-profile');
check(count(iterator_to_array($sdk->watch())) === 1, 'Valid quoted parameter was rejected');
$sdk->close();
$sdk = client('crlf-over-limit', maxStreamEventBytes: 256);
$events = $sdk->watch();
try {
    throws(StreamProtocolError::class, fn() => $events->getIterator()->current());
} finally { $events->close(); }
$sdk->close();
$sdk = client('cr-at-limit', maxStreamEventBytes: 256);
$events = $sdk->watch();
try {
    check($events->getIterator()->current() instanceof ProgressReady, 'Lone CR at limit was rejected');
} finally { $events->close(); }
$sdk->close();
$sdk = client('terminal-cr-at-limit', maxStreamEventBytes: 256);
check(iterator_to_array($sdk->watch()) === [], 'Terminal ending in a lone CR was lost');
$sdk->close();

$sdk = client('close-before');
$sdk->watch()->close();
$sdk->close();
$sdk = client('block-exit-before');
$events = $sdk->watch();
$error = throws(LogicException::class, static function () use ($events): void {
    try { throw new LogicException('sentinel'); }
    finally { $events->close(); }
});
check($error->getMessage() === 'sentinel', 'Unexpected error when leaving before iteration');
$sdk->close();
$sdk = client('close-mid');
$events = $sdk->watch();
try {
    foreach ($events as $item) {
        check($item->value === 'first', 'First item did not flush');
        break;
    }
} finally { $events->close(); }
$sdk->close();

$token = new CancellationToken();
$sdk = client('cancel-before');
$events = $sdk->watch($token);
$token->cancel();
throws(CancelledException::class, fn() => iterator_to_array($events));
$sdk->close();

$token = new CancellationToken();
$token->onCancel(static fn() => throw new LogicException('listener failed'));
$sdk = client('cancel-idle');
$events = $sdk->watch($token);
$error = throws(LogicException::class, fn() => $token->cancel());
check($error->getMessage() === 'listener failed', 'Cancellation lost the listener failure');
check(file_get_contents(getenv('CRUCIBLE_STREAM_TEST_ENDPOINT') . '/cancel-idle-observed') === '',
    'Cancellation left the idle connection open');
$events->close();
$sdk->close();

$sentinel = new LogicException('poll listener failed');
$token = new CancellationToken(static fn() => true);
$token->onCancel(static fn() => throw $sentinel);
check(throws(CancelledException::class, fn() => $token->check())->getPrevious() === $sentinel,
    'Polling cancellation lost the listener failure');

$calls = 0;
$unsubscribe = $token->onCancel(static function () use (&$calls): void { $calls++; });
check($calls === 1, 'Registering after cancellation did not run the listener immediately');
$unsubscribe();
$token->cancel();
check($calls === 1, 'The late cancellation listener ran again');

$started = null;
$token = new CancellationToken(static function () use (&$started): bool {
    return $started !== null && hrtime(true) - $started > 50_000_000;
});
$sdk = client('cancel-mid');
throws(CancelledException::class, function () use ($sdk, $token, &$started): void {
    foreach ($sdk->watch($token) as $item) $started ??= hrtime(true);
});
$sdk->close();

$token = new CancellationToken();
$sdk = client('cancel-buffered');
throws(CancelledException::class, function () use ($sdk, $token): void {
    foreach ($sdk->watch($token) as $item) $token->cancel();
});
$sdk->close();
foreach (['deadline-buffered', 'deadline'] as $name) {
    $sdk = client($name);
    try {
        throws(TimeoutException::class, function () use ($sdk): void {
            foreach ($sdk->watch() as $item) $GLOBALS['streamClockOffset'] = 31_000_000_000;
        });
        check(isset($GLOBALS['streamClockOffset']), 'Deadline expired before the first item');
    } finally {
        unset($GLOBALS['streamClockOffset']);
        $sdk->close();
    }
}
echo "PHP native response streaming passed\n";
}
