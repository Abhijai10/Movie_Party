// Test-only harness for the join preview. Never imported by production.
import { createRoot } from "react-dom/client";
import { MotionProvider } from "../components/mp/MotionProvider";
import { useState, type JSX } from "react";
import { JoinPartyView } from "../views/JoinPartyView";
import "../styles.css";

const ROOM_CODE = "AbCdEfGhIjKlMnOp";

function base64Url(value: string): string {
  return btoa(value).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

const descriptor = base64Url(
  JSON.stringify({
    v: 1,
    protocol_major: 1,
    protocol_minor: 0,
    room_id: ROOM_CODE,
    host_ip: "100.64.0.2",
    host_port: 41234,
    expires_at_ms: Date.now() + 3 * 60 * 60 * 1000,
  }),
);

const invite = `movieparty://join/${ROOM_CODE}#${descriptor}`;

function Fixture(): JSX.Element {
  const [joining, setJoining] = useState(false);

  return (
    <JoinPartyView
      isJoining={joining}
      error={null}
      initialInvite={invite}
      onBack={() => {}}
      onJoin={async () => {
        setJoining(true);
        await new Promise((resolve) => setTimeout(resolve, 300));
        setJoining(false);
        return false;
      }}
    />
  );
}

const rootElement = document.getElementById("root");
if (rootElement)
  createRoot(rootElement).render(
    <MotionProvider>
      <Fixture />
    </MotionProvider>,
  );
