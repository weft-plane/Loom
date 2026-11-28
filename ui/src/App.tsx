import { useEffect, useState } from "react";
import { AUTH_EVENT, setToken } from "./api";
import { useRoute } from "./hooks";
import Sessions from "./Sessions";
import SessionView from "./SessionView";
import TokenGate from "./TokenGate";

export default function App() {
  const route = useRoute();
  const [locked, setLocked] = useState(false);
  // Bumped after unlocking, so every view loads again with the token.
  const [epoch, setEpoch] = useState(0);
  useEffect(() => {
    const ask = () => {
      setToken(null); // whatever we had is not (or no longer) accepted
      setLocked(true);
    };
    window.addEventListener(AUTH_EVENT, ask);
    return () => window.removeEventListener(AUTH_EVENT, ask);
  }, []);

  const m = route.match(/^\/s\/([^?]+)/);
  return (
    <div className="app">
      <header className="top">
        <a href="#/" className="brand">
          Loom
        </a>
        <span className="muted">agent context control plane</span>
      </header>
      <main key={epoch}>
        {locked ? (
          <TokenGate
            onUnlocked={() => {
              setLocked(false);
              setEpoch((e) => e + 1);
            }}
          />
        ) : m ? (
          <SessionView id={decodeURIComponent(m[1])} />
        ) : (
          <Sessions />
        )}
      </main>
    </div>
  );
}
