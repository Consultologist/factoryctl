# The stand-in for api.anthropic.com (0.2.0, Task 11): answers Claude Code's requests to
# /v1/messages as /tmp/mode says, over TLS on 127.0.0.1:443 with a self-signed certificate made
# by rows.sh. Started from the 2026-12-01 probe's server. Its replies are made up, apart from the
# shape of a real plan limit (the unified rate-limit headers), which two M39 logs showed.
#
# /tmp/mode: `[after1] <kind> [<reset> [<overage-disabled-reason>]]`; /tmp/settings-mode, if
# there, how the organisation's settings are answered (see do_GET). With `after1`, the first
# request of the row is answered with one Bash tool call (a turn of work), the rest as <kind>.
# Every request is logged to /tmp/requests.log (time, path, kind, the model asked for); for the
# stdin rows the one text block that holds the stdin goes to /tmp/stdin-block-<n>.txt. The token
# is never logged, only whether one came, and nothing else of a request is kept.
import json, os, socket, ssl, sys, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

T0 = time.time()
U = 'anthropic-ratelimit-unified-'


def mode():
    with open('/tmp/mode') as f:
        return f.read().split()


def log(s):
    with open('/tmp/requests.log', 'a') as f:
        f.write(f'{time.time() - T0:.1f}s {s}\n')


def count():
    """How many /v1/messages requests this row has had, this one included."""
    try:
        with open('/tmp/count') as f:
            n = int(f.read().strip() or 0)
    except FileNotFoundError:
        n = 0
    n += 1
    with open('/tmp/count', 'w') as f:
        f.write(str(n))
    return n


def sse(events):
    return ''.join(f'event: {e}\ndata: {json.dumps(d)}\n\n' for e, d in events).encode()


def message(blocks, stop):
    ev = [('message_start', {'type': 'message_start', 'message': {
        'id': 'msg_fake', 'type': 'message', 'role': 'assistant', 'model': 'claude-stand-in',
        'content': [], 'stop_reason': None, 'stop_sequence': None,
        'usage': {'input_tokens': 1, 'output_tokens': 1}}})]
    for i, (start, delta) in enumerate(blocks):
        ev.append(('content_block_start', {'type': 'content_block_start', 'index': i, 'content_block': start}))
        ev.append(('content_block_delta', {'type': 'content_block_delta', 'index': i, 'delta': delta}))
        ev.append(('content_block_stop', {'type': 'content_block_stop', 'index': i}))
    ev.append(('message_delta', {'type': 'message_delta', 'delta': {'stop_reason': stop, 'stop_sequence': None}, 'usage': {'output_tokens': 2}}))
    ev.append(('message_stop', {'type': 'message_stop'}))
    return sse(ev)


TEXT = message([({'type': 'text', 'text': ''}, {'type': 'text_delta', 'text': 'probe-ok'})], 'end_turn')
TOOL = message([({'type': 'tool_use', 'id': 'toolu_fake1', 'name': 'Bash', 'input': {}},
                 {'type': 'input_json_delta', 'partial_json': json.dumps({'command': 'true', 'description': 'a turn of work'})})],
               'tool_use')


class H(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def log_message(self, *a):
        pass

    def send(self, code, body, headers=None, ctype='application/json'):
        b = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(code)
        self.send_header('content-type', ctype)
        self.send_header('content-length', str(len(b)))
        for k, v in (headers or {}).items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(b)

    def err(self, code, typ, msg, headers=None):
        self.send(code, {'type': 'error', 'error': {'type': typ, 'message': msg}, 'request_id': 'req_fake'}, headers)

    def do_GET(self):
        p = self.path.split('?')[0]
        # The organisation's settings (/api/claude_code/settings, and policy_limits read with
        # them): 404, as for an account without any, unless /tmp/settings-mode says `500`, `401`
        # or `stall` (an answer that never comes).
        try:
            with open('/tmp/settings-mode') as f:
                sm = f.read().strip()
        except FileNotFoundError:
            sm = '404'
        if p not in ('/api/claude_code/settings', '/api/claude_code/policy_limits'):
            sm = '404'
        log('GET ' + p + ('' if sm == '404' else ' settings-mode=' + sm))
        if sm == '500':
            return self.err(500, 'api_error', 'Internal server error')
        if sm == '401':
            return self.err(401, 'authentication_error', 'Invalid bearer token')
        if sm == 'stall':
            time.sleep(300)
            self.close_connection = True
            return
        self.send(404, {'type': 'error', 'error': {'type': 'not_found_error', 'message': 'x'}})

    def do_POST(self):
        n = int(self.headers.get('content-length') or 0)
        raw = self.rfile.read(n)
        p = self.path.split('?')[0]
        if not p.endswith('/v1/messages'):
            log('POST ' + p)
            return self.send(404, {'type': 'error', 'error': {'type': 'not_found_error', 'message': 'x'}})
        m = mode()
        after1 = m[0] == 'after1'
        if after1:
            m = m[1:]
        kind = m[0]
        reset = int(m[1]) if len(m) > 1 else 0
        why = m[2] if len(m) > 2 else 'org_level_disabled_until'
        try:
            body = json.loads(raw)
            model = body.get('model')
        except Exception:
            body, model = {}, '?'
        a = self.headers.get('authorization', '')
        k = count()
        # Only what a row checks is kept: for the stdin rows, the user message's text block that
        # holds the stdin's marker. The rest of a request (Claude Code's own instructions, the
        # machine it describes) is never saved.
        for m in body.get('messages') or []:
            c = m.get('content') if m.get('role') == 'user' else None
            blocks = [c] if isinstance(c, str) else [b.get('text') for b in c or [] if isinstance(b, dict) and b.get('type') == 'text']
            for t in blocks:
                if isinstance(t, str) and 'MARKER-STDIN' in t:
                    with open(f'/tmp/stdin-block-{k}.txt', 'w', encoding='utf-8') as f:
                        f.write(t)
        log(f'POST /v1/messages #{k} mode={"after1 " if after1 else ""}{kind} model={model} auth={"bearer" if a.startswith("Bearer") else "none"}')
        if after1 and k == 1:
            return self.send(200, TOOL, None, 'text/event-stream')

        def lim(claim, ov='rejected', reason=why, with_reset=True):
            h = {U + 'status': 'rejected', U + 'overage-status': ov}
            if with_reset:
                h[U + 'reset'] = str(reset)
            if claim:
                h[U + 'representative-claim'] = claim
            if ov == 'rejected':
                h[U + 'overage-disabled-reason'] = reason
            return h

        if kind in ('weekly', 'fivehour') and time.time() < reset:
            return self.err(429, 'rate_limit_error', 'This request would exceed your account rate limit.',
                            lim('seven_day' if kind == 'weekly' else 'five_hour'))
        if kind == 'spend':
            # The 2026-12-01 row: a plan limit with extra usage refused (a spend limit) behind it.
            return self.err(429, 'rate_limit_error', 'You have hit your monthly spend limit.', lim('seven_day'))
        if kind == 'spendalone':
            # Made up: extra usage refused, with no plan limit (no claim, no reset) behind it.
            return self.err(429, 'rate_limit_error', 'You have hit your monthly spend limit.',
                            lim(None, 'rejected', 'out_of_credits', with_reset=False))
        if kind == 'plain429':
            return self.err(429, 'rate_limit_error', 'Too many requests')
        if kind == '401':
            return self.err(401, 'authentication_error', 'Invalid bearer token')
        if kind == 'revoked':
            return self.err(403, 'permission_error', 'OAuth token has been revoked. Please obtain a new token.')
        if kind == 'orgoff':
            return self.err(403, 'permission_error', 'OAuth authentication is currently not allowed for this organization.')
        if kind == 'hold':
            # Made up: the real answer for an account on hold is not known.
            return self.err(403, 'permission_error', 'Your account is on hold.')
        if kind == 'credit':
            return self.err(400, 'invalid_request_error', 'Your credit balance is too low to access the Anthropic API.')
        if kind == 'model':
            return self.err(404, 'not_found_error', 'model: claude-none')
        if kind == '500':
            return self.err(500, 'api_error', 'Internal server error')
        if kind == '529':
            return self.err(529, 'overloaded_error', 'Overloaded')
        if kind == 'drop':
            # A lost connection: closed without an answer.
            self.close_connection = True
            try:
                self.connection.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            return
        self.send(200, TEXT, None, 'text/event-stream')


srv = ThreadingHTTPServer(('127.0.0.1', 443), H)
c = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
c.load_cert_chain('/tmp/c.pem', '/tmp/k.pem')
srv.socket = c.wrap_socket(srv.socket, server_side=True)
srv.serve_forever()
