import { forwardRef, type ReactNode } from "react";
import { m, type HTMLMotionProps } from "framer-motion";
import type { LucideIcon } from "lucide-react";
import { buttonClasses, type ButtonSize } from "../Button";

type CinemaButtonProps = Omit<HTMLMotionProps<"button">, "ref"> & {
  children: ReactNode;
  variant?: "primary" | "ghost" | "neutral";
  size?: ButtonSize;
  className?: string;
  icon?: LucideIcon;
  iconPos?: "left" | "right";
};

export const CinemaButton = forwardRef<HTMLButtonElement, CinemaButtonProps>(function CinemaButton(
  { children, variant = "primary", size = "standard", className = "", icon: Icon, iconPos = "right", ...props },
  ref,
) {
  const base = buttonClasses(variant === "neutral" ? "secondary" : variant, size);

  return (
    <m.button
      ref={ref}
      className={`${base} mp-button--cinema ${className}`}
      type="button"
      {...props}
    >
      {Icon && iconPos === "left" && <Icon className="w-4 h-4 shrink-0" strokeWidth={1.6} />}
      <span className="min-w-0" style={{ textWrap: "balance" }}>
        {children}
      </span>
      {Icon && iconPos === "right" && <Icon className="w-4 h-4 shrink-0" strokeWidth={1.6} />}
    </m.button>
  );
});

export default CinemaButton;
