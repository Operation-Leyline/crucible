<?php
declare(strict_types=1);
namespace CrucibleGenerated\Runtime;

/** Owned response with raw (content-encoded) body chunks. */
interface StreamingResponseBody
{
    public function metadata(): HttpResponse;
    /** Returns null at EOF. Throws NetworkException on transport failure. */
    public function nextChunk(): ?string;
    /** Releases the response. Safe to call more than once. */
    public function close(): void;
}
