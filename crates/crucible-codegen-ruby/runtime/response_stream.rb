# frozen_string_literal: true
require 'zlib'
module CrucibleGenerated
  module Runtime
    # A single-use stream of generated model values. Close it when abandoning it.
    class ResponseStream
      include ::Enumerable

      UniqueObject = ::Class.new(::Hash) do
        def []=(key, value)
          raise ::ArgumentError, 'Duplicate JSON member' if key?(key)
          super
        end
      end
      private_constant :UniqueObject

      attr_reader :metadata

      def initialize(body, scope, limit:, item:, failure:)
        @body, @scope, @limit, @item, @failure = body, scope, limit, item, failure
        @metadata = body.metadata
        @reader = ::Mutex.new
        @started = false
        @closed = false
        self.class.validate_profile(@metadata.headers)
      end

      def close
        @closed = true
        @body.close
      end

      def each
        return enum_for(__method__) unless block_given?
        @reader.synchronize do
          raise ::IOError, 'Response stream has already been consumed' if @started
          @started = true
        end
        begin
          late = nil
          frames do |event, text|
            raw = decode(text)
            case event
            when '', 'message'
              item = modeled { @item.call(raw) }
              @scope.check
              yield item
              @scope.check unless @closed
            when 'crucible.complete'
              raise StreamProtocolError, 'Invalid completion' unless raw.is_a?(::Hash) && raw.empty?
              @terminal = true
            when 'crucible.error'
              late = modeled { decode_error(raw) }
              @terminal = true
            else
              raise StreamProtocolError, 'Unknown stream event'
            end
          end
          @scope.check unless @closed
          raise late if late && !@closed
          self
        ensure
          close
        end
      end

      def self.validate_profile(headers)
        content_type = headers.fetch('content-type', '').b
        media = content_type[/\A[^;]*/]
        offset = media.length
        parameter = /\G;\s*([!#$%&'*+.^_`|~\w-]+)\s*=\s*(?:"((?:[^"\\]|\\.)*)"|([!#$%&'*+.^_`|~\w-]+))\s*/
        params = {}
        while offset < content_type.length
          match = parameter.match(content_type, offset)
          raise StreamProtocolError, 'Invalid stream media type' unless match && !params.key?(match[1].downcase)
          params[match[1].downcase] = match[2]&.gsub(/\\(.)/, '\1') || match[3]
          offset = match.end(0)
        end
        unless media.strip.casecmp?('text/event-stream') && params['crucible-stream'] == '1' &&
            params.fetch('charset', 'utf-8').casecmp?('utf-8') &&
            headers.fetch('content-encoding', 'identity').strip.casecmp?('identity')
          raise StreamProtocolError, 'Unsupported stream media type or encoding'
        end
      end

      def self.opening_error(body, limit)
        metadata = body.metadata
        bytes = +''.b
        while (chunk = body.next_chunk)
          # Discard the entire body rather than decode an oversized prefix.
          return nil if bytes.bytesize + chunk.bytesize > limit
          bytes << chunk
        end
        decoded = case metadata.headers.fetch('content-encoding', 'identity').strip.downcase
        when '', 'identity' then bytes
        when 'gzip', 'x-gzip' then inflate(bytes, limit, 31, multiple: true)
        when 'deflate' then inflate(bytes, limit, 15) || inflate(bytes, limit, -15)
        end
        HttpResponse.new(metadata.status, headers: metadata.headers, body: decoded) if decoded
      end

      def self.inflate(bytes, limit, window, multiple: false)
        output, offset = +''.b, 0
        loop do
          inflater = ::Zlib::Inflate.new(window)
          begin
            until inflater.finished?
              piece = bytes.byteslice(offset, 512)
              return nil if piece.nil? || piece.empty?
              consumed = inflater.total_in
              inflater.inflate(piece) do |part|
                return nil if output.bytesize + part.bytesize > limit
                output << part
              end
              offset += inflater.total_in - consumed
            end
          ensure
            inflater.close
          end
          return output if offset == bytes.bytesize
          return nil unless multiple
          if bytes.byteslice(offset, 2) != "\x1f\x8b".b
            return output if bytes.byteslice(offset..).each_byte.all?(&:zero?)
            return nil
          end
        end
      rescue ::Zlib::Error
        nil
      end
      private_class_method :inflate

      private

      def frames
        line, data, event = +''.b, +''.b, ''
        size, cr_size, first = 0, nil, true
        pending = nil
        until @closed
          @scope.check
          chunk = begin
            @body.next_chunk
          rescue NetworkError
            @scope.check
            raise StreamProtocolError, 'Interrupted response stream', cause: nil unless @closed
            return
          end
          break unless chunk
          chunk.each_byte do |byte|
            return if @closed
            if cr_size
              previous, cr_size = cr_size, nil
              if byte == 10
                raise StreamProtocolError, 'Stream event exceeds byte limit' if previous >= @limit
                size += 1 if size.positive?
                next
              end
            end
            if pending
              @scope.check
              yield(*pending)
              pending = nil
              return if @closed
            end
            raise StreamProtocolError, 'Bytes after terminal event' if @terminal
            size += 1
            raise StreamProtocolError, 'Stream event exceeds byte limit' if size > @limit
            unless byte == 10 || byte == 13
              line << byte
              next
            end
            cr_size = size if byte == 13
            line = line.delete_prefix("\xef\xbb\xbf".b) if first
            first = false
            line.force_encoding(::Encoding::UTF_8)
            raise StreamProtocolError, 'Invalid stream UTF-8' unless line.valid_encoding?
            if line.empty?
              if !data.empty?
                text = data.delete_suffix("\n")
                if cr_size == @limit
                  # The optional LF counts toward this frame's physical limit.
                  pending = [event, text]
                else
                  @scope.check
                  yield event, text
                end
              elsif !['', 'message'].include?(event)
                raise StreamProtocolError, 'Control event without data'
              end
              data, event, size = +''.b, '', 0
            elsif !line.start_with?(':')
              field, _, value = line.partition(':')
              value = value.delete_prefix(' ')
              case field
              when 'event' then event = value
              when 'data' then data << value.b << 10
              end
            end
            line = +''.b
          end
        end
        return if @closed
        if pending
          @scope.check
          yield(*pending)
          return if @closed
        end
        raise StreamProtocolError, 'Stream ended without a complete terminal event' unless @terminal && size.zero?
      end

      def decode(text)
        value = ::JSON.parse(text, object_class: UniqueObject, decimal_class: JsonNumber,
          max_nesting: 255, create_additions: false, allow_nan: false)
        ExactJson.validate_strings(value)
        value
      rescue ::JSON::ParserError, ::ArgumentError
        raise StreamProtocolError, 'Invalid stream JSON', cause: nil
      end

      def modeled
        yield
      rescue ::ArgumentError, ::TypeError, ::RangeError
        raise StreamProtocolError, 'Invalid modeled stream value', cause: nil
      end

      def decode_error(raw)
        unless raw.is_a?(::Hash) && raw['type'].is_a?(::String) && !raw['type'].empty? &&
            raw['status'].is_a?(::Integer) && (400..599).cover?(raw['status']) && raw['error'].is_a?(::Hash)
          raise StreamProtocolError, 'Invalid terminal error'
        end
        @failure.call(raw['type'], raw['status'], raw['error'], metadata)
      end
    end
  end
end
