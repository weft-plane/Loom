import { useState } from "react";
import { setToken, tokenWorks } from "./api";

/** Shown when the server wants a token. The token stays in this tab's session storage only. */
export default function TokenGate({ onUnlocked }: { onUnlocked: () => void }) {
  const [value, setValue] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const submit = async () => {
    const token = value.trim();
    if (!token) return;
    setBusy(true);
    setError(null);
    try {
      if (await tokenWorks(token)) {
        setToken(token);
        onUnlocked();
      } else {
        setError("That token was not accepted.");
      }
    } catch {
      setError("Could not reach Loom.");
    } finally {
      setBusy(false);
    }
  };

  return (
    <form
      className="tokengate"
      onSubmit={(e) => {
        e.preventDefault();
        void submit();
      }}
    >
      <h2>This Loom needs a token</h2>
      <p className="muted">Ask whoever runs it for yours. It is kept in this browser tab only and sent with each request.</p>
      <label>
        Token
        <input type="password" value={value} onChange={(e) => setValue(e.target.value)} autoComplete="off" autoFocus aria-label="Token" />
      </label>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      <button type="submit" disabled={busy || !value.trim()}>
        Unlock
      </button>
    </form>
  );
}
