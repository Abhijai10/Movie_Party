import type { ButtonHTMLAttributes, ReactNode } from "react";

export type ButtonVariant = "primary" | "secondary" | "danger" | "ghost";
export type ButtonSize = "compact" | "settings" | "standard" | "hero";

export function buttonClasses(variant: ButtonVariant, size: ButtonSize): string {
  return `mp-button mp-button-${variant} mp-button--${size}`;
}

type ButtonProps = ButtonHTMLAttributes<HTMLButtonElement> & {
  children: ReactNode;
  variant?: ButtonVariant;
  size?: ButtonSize;
  isLoading?: boolean;
};

export function Button({
  children,
  className,
  variant = "secondary",
  size = "standard",
  isLoading = false,
  disabled,
  ...props
}: ButtonProps) {
  const classes = [buttonClasses(variant, size), className].filter(Boolean).join(" ");

  return (
    <button className={classes} type="button" disabled={disabled || isLoading} aria-busy={isLoading || undefined} {...props}>
      {isLoading ? "Working..." : children}
    </button>
  );
}
