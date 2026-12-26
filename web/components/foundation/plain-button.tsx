/**
 * A <button> with Button's look and none of its script: Silicon UI's Button brings the motion library, which the public
 * pages do not load (DESIGN.md, "Pages"). ButtonLink draws the same look without script on any element it is given.
 * Server-safe. In the workspace, use Silicon UI's Button.
 *
 *   <PlainButton variant="secondary" onClick={reset}>Try again</PlainButton>
 */
import type { AnchorHTMLAttributes, ButtonHTMLAttributes } from "react";
import { ButtonLink } from "@teamofsilicons/silicon-ui/button-link";
import type { ButtonSize, ButtonVariant } from "@teamofsilicons/silicon-ui/button";

export interface PlainButtonProps extends Omit<ButtonHTMLAttributes<HTMLButtonElement>, "type"> {
  variant?: ButtonVariant;
  size?: ButtonSize;
}

/** What ButtonLink renders in place of <a>: it hands over the look, and an address a button has no use for. */
function Element({ href, ...props }: AnchorHTMLAttributes<HTMLAnchorElement> & { href: string }) {
  void href;
  return <button {...(props as ButtonHTMLAttributes<HTMLButtonElement>)} type="button" />;
}

export function PlainButton({ children, ...props }: PlainButtonProps) {
  return <ButtonLink data-sq="surface" {...(props as AnchorHTMLAttributes<HTMLAnchorElement>)} href="" as={Element}>{children}</ButtonLink>;
}
