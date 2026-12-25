"use client";

/**
 * The signed-in account's menu behind its photo (Silicon UI's user menu): the profile photo from Silicon Accounts
 * (`pfp_url`), the display name, the c: or si: id and whether it is a Carbon or a Silicon, the account's own page at
 * Silicon Accounts, search, and sign out. Below 640 px it opens as a bottom sheet. Calc has one light theme, so the menu
 * offers no theme choice.
 */
import { useState } from "react";
import { Bell, BookUser, Building2, CircleUserRound, Search } from "lucide-react";
import { UserMenu } from "@/components/silicon-ui/user-menu/user-menu";
import { OrganizationSettings, useOrganizations } from "@/components/people/organizations";
import { ContactsDialog } from "@/components/people/contacts-dialog";
import { NotificationsDialog } from "@/components/workspace/notifications-dialog";
import type { SessionAccount } from "@/lib/account";
import { kindNoun } from "@/lib/format";
import { notifyError } from "@/lib/notify";
import { openCommandPalette } from "@/lib/commands";
import { useSignOut } from "@/lib/client/session";

export function AccountMenu({ account, accountsUrl, isApple, search = true }: { account: SessionAccount; accountsUrl: string; isApple: boolean; search?: boolean }) {
  const { signOut } = useSignOut();
  const [notificationsOpen, setNotificationsOpen] = useState(false);
  const [contactsOpen, setContactsOpen] = useState(false);
  const [settingsId, setSettingsId] = useState("");
  const organizations = useOrganizations();
  const admins = organizations.data?.organizations.filter(o => o.capabilities.admin || o.capabilities.owner || o.capabilities.team_admins?.length) ?? [];
  const settings = admins.find(o => o.org_id === settingsId);
  return (
    <><UserMenu
      user={{ name: account.display_name, email: account.id, plan: kindNoun(account.kind), avatarSrc: account.pfp_url ?? undefined }}
      showTheme={false}
      onSignOut={async () => {
        try {
          await signOut();
        } catch (failure) {
          notifyError(failure, "Could not sign out");
        }
      }}
      align="end"
      items={[
        { label: "Your account", icon: <CircleUserRound size={16} strokeWidth={1.75} />, onSelect: () => void window.open(accountsUrl, "_blank", "noopener") },
        { label: "Contacts", icon: <BookUser size={16} />, onSelect: () => setContactsOpen(true) },
        ...admins.map(o => ({ label: o.name+" settings", icon: <Building2 size={16} />, onSelect: () => setSettingsId(o.org_id) })),
        { label: "Notifications", icon: <Bell size={16} strokeWidth={1.75} />, onSelect: () => setNotificationsOpen(true) },
        ...(search ? [{ label: "Search and jump", icon: <Search size={16} strokeWidth={1.75} />, keys: isApple ? ["⌘", "K"] : ["Ctrl", "K"], onSelect: openCommandPalette }] : []),
      ]}
    />{settings && <OrganizationSettings key={settings.org_id} org={settings} open onOpenChange={open => {if (!open) setSettingsId("");}} />}
    {contactsOpen && <ContactsDialog key={account.uuid} accountId={account.uuid} open onOpenChange={setContactsOpen} />}
    <NotificationsDialog accountId={account.uuid} open={notificationsOpen} onOpenChange={setNotificationsOpen} /></>
  );
}
