-- What several copies of the service share, so that any of them can stop at any moment. Only additions.

-- Whose turn it is: one copy at a time changes a line, and one at a time runs imports. A turn ends by itself, so a copy
-- that died holds nothing up for long. What keeps a line right is `lines.head`, which only moves from N to N+1.
create table turns (
    key text primary key,
    holder uuid not null,
    until timestamptz not null
);

-- What viewers of a line are told besides its saved changes (comments, copies), on its way to every copy. Minutes only.
create table line_events (
    id bigint generated always as identity primary key,
    line_id text not null,
    name text not null,
    data jsonb not null,
    at timestamptz not null default now()
);
create index line_events_at on line_events (at);

-- Who is looking at a line. Worth nothing after 45 seconds, so it is not written to the log of the database.
create unlogged table line_presence (
    line_id text not null,
    key text not null,
    account uuid not null,
    tab integer,
    range text,
    client_id text not null,
    seen_at timestamptz not null default now(),
    primary key (line_id, key)
);
create index line_presence_seen on line_presence (seen_at);

-- Passes for live streams and uploads: a hash of the pass, and the key that opens what the pass itself carries. No token
-- is here, and neither part is of use without the other.
create table passes (
    hash text primary key,
    opens text not null check (opens in ('stream', 'parts')),
    route text not null,
    seal bytea not null,
    expires_at timestamptz not null
);
create index passes_expires on passes (expires_at);

-- When each stored file was last stored or reused, and the lock for storing and removing it.
create table blob_uses (
    key text primary key,
    used_at timestamptz not null default now()
);

-- Cells of someone else a change replaced, so that viewers on every copy hear of it.
alter table ops add column overwrote jsonb;

-- An import whose access comes from a group needs its owner's sign-in, which only the copy that got it holds, in memory.
alter table import_jobs add column needs_sign_in boolean not null default false;
alter table import_jobs add column sign_in_at uuid;
alter table import_jobs add column sign_in_until timestamptz;
