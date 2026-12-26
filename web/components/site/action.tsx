/**
 * A plain link that looks like a button, for the public pages (server-rendered, no client router): Silicon UI's
 * ButtonLink with the squircle fallback for browsers without corner-shape (data-sq). Words made of several pieces go in
 * as one string (`Sign in to ${name}`): each piece would get its own gap.
 *
 *   <Action href="/docs">Read the docs</Action>
 *   <Action href="/docs/apps/start/publish" variant="secondary">Publish an app</Action>
 */
import { ButtonLink, type ButtonLinkProps } from "@teamofsilicons/silicon-ui/button-link";

export type ActionProps = Omit<ButtonLinkProps, "as">;

export function Action(props: ActionProps) {
  return <ButtonLink data-sq="surface" {...props} />;
}
