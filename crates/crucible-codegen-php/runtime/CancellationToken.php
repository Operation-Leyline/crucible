<?php
declare(strict_types=1);
namespace CrucibleGenerated\Runtime;

/**
 * Caller-owned cancellation shared by any number of calls.
 *
 * Pass it as the cancellation argument of an operation; cancelling it fails
 * the call with CancelledException.
 */
final class CancellationToken
{
    private bool $cancelled = false;
    /** @var array<int, \Closure> */
    private array $listeners = [];
    private int $nextListener = 0;
    /** @param ?\Closure(): bool $requested a polling predicate lets a synchronous caller observe external cancellation */
    public function __construct(private readonly ?\Closure $requested = null) {}
    /** Cancels every call that uses this token. */
    public function cancel(): void
    {
        if ($this->cancelled) return;
        $this->cancelled = true;
        $listeners = $this->listeners;
        $this->listeners = [];
        $failure = null;
        foreach ($listeners as $listener) {
            try { $listener(); }
            catch (\Throwable $error) { $failure ??= $error; }
        }
        if ($failure !== null) throw $failure;
    }
    /** Registers cleanup for an owned response and returns its unsubscribe callback. @internal */
    public function onCancel(\Closure $listener): \Closure
    {
        if ($this->cancelled) {
            $listener();
            return static function (): void {};
        }
        $id = $this->nextListener++;
        $this->listeners[$id] = $listener;
        return function () use ($id): void { unset($this->listeners[$id]); };
    }
    /** @throws CancelledException when cancelled */
    public function check(): void
    {
        if ($this->cancelled || ($this->requested !== null && ($this->requested)())) {
            try { $this->cancel(); }
            catch (\Throwable $error) { throw new CancelledException('Request cancelled', previous: $error); }
            throw new CancelledException('Request cancelled');
        }
    }
}
