import { Moon, Sun } from "lucide-react";
import { setTheme, useAppTheme } from "../app/theme";
import { setPerformancePreset, usePerformancePreset } from "../app/performancePreset";
import { Button } from "./Button";

export function ThemeToggle() {
  const theme = useAppTheme();
  const light = theme === "light";
  const Icon = light ? Sun : Moon;
  return (
    <Button variant="secondary" size="compact" className="mp-theme-toggle"
      aria-label="Light appearance" aria-pressed={light}
      title={light ? "Switch to dark appearance" : "Switch to light appearance"}
      onClick={() => { setTheme(light ? "dark" : "light"); }}
      data-testid="home-theme-toggle"
    >
      <Icon size={15} aria-hidden="true" /><span>{light ? "Light" : "Dark"}</span>
    </Button>
  );
}

export function AppearanceChoice() {
  const theme = useAppTheme();
  return (
    <div className="mp-theme-choice" role="group" aria-label="Appearance">
      {(["dark", "light"] as const).map((choice) => (
        <Button key={choice} variant={choice === theme ? "primary" : "secondary"} size="settings"
          aria-pressed={choice === theme} onClick={() => { setTheme(choice); }}>
          {choice === "dark" ? "Dark" : "Light"}
        </Button>
      ))}
    </div>
  );
}

export function PerformanceChoice() {
  const mode = usePerformancePreset();
  return <select aria-label="Performance preset" className="mp-form-field"
    value={mode} onChange={(event) => {
      const value = event.target.value;
      if (value === "cinematic" || value === "balanced" || value === "low") setPerformancePreset(value);
    }}>
    <option value="cinematic">Cinematic</option>
    <option value="balanced">Balanced</option>
    <option value="low">Low resource</option>
  </select>;
}
