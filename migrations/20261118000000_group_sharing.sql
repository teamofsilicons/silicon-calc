CREATE TABLE group_shares (
    item_kind text NOT NULL CHECK (item_kind IN ('sheet', 'folder')),
    item_id text NOT NULL,
    principal text NOT NULL,
    name text NOT NULL,
    role text NOT NULL CHECK (role IN ('viewer', 'commenter', 'editor')),
    PRIMARY KEY (item_kind, item_id, principal)
);
CREATE INDEX group_shares_principal ON group_shares (principal, item_kind, item_id);

-- The group list comes from Organizations for the authenticated account on this request.
CREATE FUNCTION calc_memberships(who uuid, groups text[])
RETURNS TABLE(item_kind text, item_id text, role text)
LANGUAGE sql STABLE AS $$
    SELECT DISTINCT ON (g.item_kind, g.item_id) g.item_kind, g.item_id, g.role
    FROM (
        SELECT m.item_kind, m.item_id, m.role FROM members m WHERE m.account = who
        UNION ALL
        SELECT s.item_kind, s.item_id, s.role FROM group_shares s WHERE s.principal = ANY(groups)
    ) g
    ORDER BY g.item_kind, g.item_id,
        CASE g.role WHEN 'editor' THEN 3 WHEN 'commenter' THEN 2 ELSE 1 END DESC
$$;
