# frozen_string_literal: true
module CrucibleGenerated
  module Runtime
    # Owns a dedicated HTTP connection and exchanges one chunk per consumer demand.
    class NetHttpStream
      attr_reader :metadata

      def initialize(request, scope)
        @scope = scope
        @demand = ::Queue.new
        @events = ::Queue.new
        @closing = ::Mutex.new
        @worker = ::Thread.new do
          ::Thread.current.report_on_exception = false
          transfer(request)
        rescue ::Net::OpenTimeout, ::Net::ReadTimeout, ::Net::WriteTimeout
          @events << DeadlineError.new('Request deadline exceeded')
        rescue ::IOError, ::EOFError, ::SystemCallError, ::SocketError, ::OpenSSL::SSL::SSLError,
               ::Net::HTTPBadResponse, ::Net::HTTPHeaderSyntaxError, ::Net::ProtocolError => error
          @events << NetworkError.new(error.message)
        rescue ::StandardError => error
          @events << error
        ensure
          @events.close
        end
      end

      def open
        response = receive
        raise ::IOError, 'Transport is closed' if @closed
        @metadata = response || raise(NetworkError, 'No HTTP response')
        self
      rescue ::Exception
        close
        raise
      end

      def next_chunk
        @scope.check
        return nil if @closed
        @demand << true
        receive
      rescue ::ClosedQueueError
        receive
      end

      def close
        @closing.synchronize do
          return if @closed
          @closed = true
          @demand.close
          @worker&.kill
          @worker&.join
          @events.close
        end
      end

      private

      def receive
        loop do
          @scope.check
          # A closed queue may still hold the worker's final event.
          if @events.closed? || !@events.empty?
            event = @events.pop
            raise event if event.is_a?(::Exception)
            return event
          end
          @scope.wait(0.005)
        end
      end

      def await_demand
        loop do
          return false if @demand.closed?
          return @demand.pop unless @demand.empty?
          @scope.wait_for_demand
        end
      end

      def transfer(request)
        uri = ::URI.parse(request.url)
        http = ::Net::HTTP.new(uri.hostname, uri.port)
        http.use_ssl = uri.scheme == 'https'
        http.max_retries = 0
        http.open_timeout = http.read_timeout = http.write_timeout = @scope.remaining
        headers = request.headers.merge('accept-encoding' => 'identity', 'connection' => 'close')
        message = ::Net::HTTPGenericRequest.new(request.method, !request.body.nil?, true, uri.request_uri, headers)
        message.body = request.body unless request.body.nil?
        http.start do |connection|
          catch(:close_stream) do
            connection.request(message) do |response|
              status = response.code.to_i
              @events << HttpResponse.new(status, headers: response.to_hash.transform_values { |values| values.join(', ') })
              throw :close_stream unless await_demand
              length = response['content-length']
              raise ::EOFError, 'Invalid Content-Length' if length && !/\A[0-9]+\z/.match?(length)
              received = 0
              response.read_body do |chunk|
                next if chunk.empty?
                received += chunk.bytesize
                @events << chunk
                throw :close_stream unless await_demand
              end
              if ![204, 304].include?(status) && length && !response['transfer-encoding'] && received != length.to_i
                raise ::EOFError, 'Truncated response body'
              end
            end
          end
        end
      end
    end
  end
end
