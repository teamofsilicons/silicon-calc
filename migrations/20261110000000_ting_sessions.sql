-- Live addresses are leases, never sign-in credentials or durable recipients.
create table ting_import_sessions (
    session_id text primary key,
    owner uuid not null,
    expires_at timestamptz not null
);
create index ting_import_sessions_owner on ting_import_sessions(owner, expires_at);

alter table outbox drop constraint outbox_status_check;
alter table outbox add constraint outbox_status_check
    check (status in ('pending', 'sent', 'blocked', 'failed', 'not_configured'));

-- Only untouched requests can be rewritten safely. An attempted request may
-- already have an acceptance at Ting; changing its body would break replay.
with names(old, new) as (values
    ('calc.mention.received', 'calc.mentionReceived'),
    ('calc.comment.created', 'calc.commentCreated'),
    ('calc.comment.replied', 'calc.commentReplied'),
    ('calc.thread.resolved', 'calc.threadResolved'),
    ('calc.copy.merged', 'calc.copyMerged'),
    ('calc.sheet.shared', 'calc.sheetShared')
)
update outbox set type = names.new, body = jsonb_set(body, '{type}', to_jsonb(names.new))
from names where outbox.type = names.old and attempts = 0 and status in ('pending', 'not_configured');
