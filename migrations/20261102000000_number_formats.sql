CREATE TABLE number_formats (
    id uuid PRIMARY KEY,
    account_id uuid NOT NULL,
    name text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 80),
    code text NOT NULL CHECK (octet_length(code) BETWEEN 1 AND 512),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX number_formats_account_name ON number_formats (account_id, lower(name));
