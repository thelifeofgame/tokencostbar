import json
import os
import sqlite3
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path

now = datetime.now(timezone.utc).isoformat()
entries = [
    {
        'key': key,
        'providerId': key,
        'displayName': name,
        'planName': name,
        'billingType': 'subscription',
        'dataMode': 'local_logs_only',
        'status': 'stale',
        'updatedAt': now,
        'details': [],
        'windows': [
            {
                'windowId': 'weekly',
                'label': 'Weekly quota',
                'durationSeconds': 604800,
                'usedPercent': 25,
                'remainingPercent': 75,
            },
        ],
    }
    for key, name in [('claude', 'Claude'), ('openai', 'ChatGPT')]
]
with sqlite3.connect(Path(sys.argv[1]) / 'tokenbar.db') as db:
    db.execute('CREATE TABLE kv (key TEXT PRIMARY KEY, value TEXT NOT NULL)')
    db.execute('INSERT INTO kv VALUES (?, ?)', ('entries', json.dumps(entries)))

# An older model should appear in the default 30-day report and disappear
# after selecting seven days. The recent model should remain in both reports.
projects = Path(os.environ['CLAUDE_CONFIG_DIR']) / 'projects'
records = []
for age, model in [(0, 'claude-smoke-recent'), (12, 'claude-smoke-older')]:
    records.append({
        'type': 'assistant',
        'timestamp': (datetime.now(timezone.utc) - timedelta(days=age, minutes=1)).isoformat(),
        'sessionId': 'windows-smoke',
        'message': {'id': model, 'model': model, 'usage': {'input_tokens': 20, 'output_tokens': 5}},
    })
(projects / 'windows-smoke.jsonl').write_text(''.join(json.dumps(record) + '\n' for record in records), encoding='utf-8')
