<?php
declare(strict_types=1);
namespace CrucibleGenerated\Runtime;

/** A dedicated cURL transfer driven only by opening and body reads. */
final class CurlResponseBody implements StreamingResponseBody
{
    private readonly HttpResponse $metadata;
    private ?\CurlHandle $easy = null;
    private ?\CurlMultiHandle $multi = null;
    private bool $added = false;
    private bool $reading = false;
    private bool $paused = false;
    private ?string $chunk = null;
    private ?int $result = null;
    private ?\Closure $unsubscribe = null;

    /** @param list<string> $requestHeaders */
    public function __construct(HttpRequest $request, array $requestHeaders, private readonly CallScope $scope)
    {
        $this->multi = curl_multi_init();
        $this->easy = curl_init($request->url);
        $status = 0;
        $headers = [];
        $opened = false;
        try {
            $milliseconds = ceil($scope->remaining() * 1000);
            curl_setopt_array($this->easy, [
                CURLOPT_CUSTOMREQUEST => $request->method,
                CURLOPT_HTTPHEADER => $requestHeaders,
                CURLOPT_FOLLOWLOCATION => false,
                CURLOPT_PROTOCOLS => CURLPROTO_HTTP | CURLPROTO_HTTPS,
                CURLOPT_NOSIGNAL => true,
                CURLOPT_SUPPRESS_CONNECT_HEADERS => true,
                CURLOPT_HTTP_CONTENT_DECODING => false,
                CURLOPT_FORBID_REUSE => true,
                CURLOPT_TIMEOUT_MS => $milliseconds <= 2147483647 ? max(1, (int)$milliseconds) : 0,
                CURLOPT_HEADERFUNCTION => static function ($handle, string $line) use (&$status, &$headers, &$opened): int {
                    if (!$opened) {
                        if (preg_match('/^HTTP\/\S+\s+(\d{3})\b/', $line, $match)) {
                            $status = (int)$match[1];
                            $headers = [];
                        } elseif (trim($line) === '') {
                            $opened = $status >= 200;
                        } elseif (str_contains($line, ':')) {
                            [$name, $value] = explode(':', $line, 2);
                            $name = strtolower(trim($name));
                            $value = trim($value);
                            $headers[$name] = isset($headers[$name]) ? $headers[$name] . ', ' . $value : $value;
                        }
                    }
                    return strlen($line);
                },
                CURLOPT_WRITEFUNCTION => function ($handle, string $chunk): int {
                    if (!$this->reading || $this->chunk !== null) {
                        $this->paused = true;
                        return CURL_WRITEFUNC_PAUSE;
                    }
                    $this->chunk = $chunk;
                    return strlen($chunk);
                },
            ]);
            if ($request->body !== null) curl_setopt($this->easy, CURLOPT_POSTFIELDS, $request->body);
            $statusCode = curl_multi_add_handle($this->multi, $this->easy);
            if ($statusCode !== CURLM_OK) throw new NetworkException(curl_multi_strerror($statusCode));
            $this->added = true;
            while (!$opened && $this->result === null) {
                $this->step();
                if (!$opened && $this->result === null) $this->wait();
            }
            if (!$opened) {
                $this->checkResult();
                throw new NetworkException('No HTTP response');
            }
            // Once final headers have arrived the caller owns the result, even
            // when this same curl_multi_exec also detected a truncated body.
            $this->metadata = new HttpResponse($status, $headers);
            $body = \WeakReference::create($this);
            $this->unsubscribe = $scope->onCancel(static fn() => $body->get()?->close());
        } catch (\Throwable $error) {
            $this->close();
            throw $error;
        }
    }

    public function metadata(): HttpResponse { return $this->metadata; }

    public function nextChunk(): ?string
    {
        $this->scope->check();
        if ($this->easy === null) return null;
        $this->reading = true;
        try {
            if ($this->paused) {
                $this->paused = false;
                if (curl_pause($this->easy, CURLPAUSE_CONT) !== CURLE_OK) throw new NetworkException('Could not resume response');
            }
            while ($this->chunk === null && $this->result === null && $this->multi !== null) {
                $this->step();
                if ($this->chunk === null && $this->result === null) $this->wait();
            }
            $this->scope->check();
            $chunk = $this->chunk;
            $this->chunk = null;
            if ($chunk === null) $this->checkResult();
            return $chunk;
        } finally {
            $this->reading = false;
        }
    }

    public function close(): void
    {
        if ($this->unsubscribe !== null) {
            ($this->unsubscribe)();
            $this->unsubscribe = null;
        }
        if ($this->multi === null) return;
        if ($this->added && $this->easy !== null) curl_multi_remove_handle($this->multi, $this->easy);
        curl_multi_close($this->multi);
        $this->easy = $this->multi = null;
        $this->chunk = null;
    }

    public function __destruct() { $this->close(); }

    private function step(): void
    {
        $this->scope->check();
        if ($this->multi === null) return;
        $result = curl_multi_exec($this->multi, $running);
        if ($result !== CURLM_OK) throw new NetworkException(curl_multi_strerror($result));
        while (($completed = curl_multi_info_read($this->multi)) !== false) {
            if ($completed['msg'] === CURLMSG_DONE) $this->result = $completed['result'];
        }
        if (!$running && $this->result === null) throw new NetworkException('Missing transfer completion');
    }

    private function wait(): void
    {
        if ($this->multi !== null && curl_multi_select($this->multi, min(0.025, $this->scope->remaining())) === -1) usleep(1000);
    }

    private function checkResult(): void
    {
        if ($this->result === CURLE_OPERATION_TIMEDOUT) throw new TimeoutException('Request deadline exceeded');
        if ($this->result !== null && $this->result !== CURLE_OK) throw new NetworkException('Interrupted HTTP response', $this->result);
    }
}
