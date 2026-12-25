-- NULL shares every tab, including future tabs. A list shares only those stable tab IDs.
alter table members add column tab_ids bigint[];
alter table invites add column tab_ids bigint[];
alter table sheets add column public_tab_ids bigint[];
alter table members add constraint members_tab_scope check (tab_ids is null or item_kind = 'sheet');
alter table invites add constraint invites_tab_scope check (tab_ids is null or item_kind = 'sheet');
