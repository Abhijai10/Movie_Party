import { AppShell } from "../components/AppShell";
import { MotionProvider } from "../components/mp/MotionProvider";

export function App() {
  return (
    <MotionProvider>
      <AppShell />
    </MotionProvider>
  );
}
