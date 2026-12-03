# The lines of a saved answer that decide how factoryctl reads it, each kind once: `api_retry`
# events (the first two and the count), `rate_limit_event`s, `assistant` objects (whether a
# subagent's, their `error`, the kind of their content), and the `result`. Message texts are cut
# short; this is for reading the evidence, never for deciding.
import json
import sys

seen = set()
retries = 0
for line in open(sys.argv[1], errors='replace'):
    try:
        o = json.loads(line)
    except Exception:
        out = 'not JSON: ' + line.strip()[:80]
    else:
        t = o.get('type') if isinstance(o, dict) else None
        if t == 'system' and o.get('subtype') == 'api_retry':
            retries += 1
            if retries > 2:
                continue
            out = 'api_retry %s: error %s, status %s' % (o.get('attempt'), o.get('error'), o.get('error_status'))
        elif t == 'rate_limit_event':
            out = 'rate_limit_event ' + json.dumps(o.get('rate_limit_info'), sort_keys=True)
        elif t == 'assistant':
            content = [c.get('type') for c in (o.get('message') or {}).get('content') or []]
            out = 'assistant%s: error %s, %s' % (' (subagent)' if o.get('parent_tool_use_id') else '', o.get('error'), content)
        elif t == 'result':
            out = 'result: is_error %s, terminal_reason %s, api_error_status %s, num_turns %s, text %r' % (
                o.get('is_error'), o.get('terminal_reason'), o.get('api_error_status'), o.get('num_turns'),
                str(o.get('result'))[:60])
        else:
            continue
    if out not in seen:
        seen.add(out)
        print(out)
if retries:
    print('api_retry events: %d' % retries)
