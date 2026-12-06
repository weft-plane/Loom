import { lazy, Suspense, useEffect, useState } from "react";
import { AUTH_EVENT, setToken } from "./api";
import { useRoute } from "./hooks";
import Sessions from "./Sessions";
import SessionView from "./SessionView";
import TokenGate from "./TokenGate";
import { loadProgress, saveProgress } from "./tourModel";

// The tour is only loaded when someone opens it.
const Tour = lazy(() => import("./Tour"));

export default function App() {
  const route = useRoute();
  const [locked, setLocked] = useState(false);
  // Bumped after unlocking, so every view loads again with the token.
  const [epoch, setEpoch] = useState(0);
  const [touring, setTouring] = useState(false);
  const [banner, setBanner] = useState(() => {
    const p = loadProgress();
    return !p.dismissedBanner && !p.finished && p.index === 0;
  });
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
        <button className="tour-open" onClick={() => { setTouring(true); setBanner(false); }} aria-label="Open the guided tutorial" title="A step-by-step tour of every feature">
          Tutorial
        </button>
      </header>
      {banner && !locked && !touring && (
        <div className="tour-banner" role="note">
          <span>
            <strong>New to Loom?</strong> Take the guided tour: about ten minutes, no agent or API key needed.
          </span>
          <button className="primary" onClick={() => { setTouring(true); setBanner(false); }}>
            Start the tour
          </button>
          <button onClick={() => { saveProgress({ dismissedBanner: true }); setBanner(false); }}>Not now</button>
        </div>
      )}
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
      {touring && !locked && (
        <Suspense fallback={null}>
          <Tour onClose={() => setTouring(false)} />
        </Suspense>
      )}
    </div>
  );
}
