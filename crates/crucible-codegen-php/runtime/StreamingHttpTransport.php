<?php
declare(strict_types=1);
namespace CrucibleGenerated\Runtime;

/** Additional transport capability for clients that open response streams. */
interface StreamingHttpTransport extends HttpTransport
{
    /** Returns after final headers. Throw NetworkException for transport failures and honor the scope. */
    public function openStream(HttpRequest $request, CallScope $scope): StreamingResponseBody;
}
