import { afterEach, describe, expect, it, vi } from "vitest";
import { getToken, headers, setToken } from "./api";

function fakeStorage() {
  const m = new Map<string, string>();
  return { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), removeItem: (k: string) => void m.delete(k) };
}

afterEach(() => vi.unstubAllGlobals());

describe("access token", () => {
  it("is remembered for the tab and cleared on request", () => {
    vi.stubGlobal("sessionStorage", fakeStorage());
    expect(getToken()).toBeNull();
    setToken("secret-token-1");
    expect(getToken()).toBe("secret-token-1");
    setToken(null);
    expect(getToken()).toBeNull();
  });

  it("goes in an Authorization header, next to the JSON type when there is a body", () => {
    vi.stubGlobal("sessionStorage", fakeStorage());
    expect(headers(true)).toEqual({ "content-type": "application/json" });
    setToken("secret-token-1");
    expect(headers(true)).toEqual({ "content-type": "application/json", authorization: "Bearer secret-token-1" });
    expect(headers(false)).toEqual({ authorization: "Bearer secret-token-1" });
  });

  it("does nothing, and does not throw, where storage is blocked", () => {
    vi.stubGlobal("sessionStorage", {
      getItem: () => {
        throw new Error("blocked");
      },
      setItem: () => {
        throw new Error("blocked");
      },
      removeItem: () => {
        throw new Error("blocked");
      },
    });
    expect(getToken()).toBeNull();
    expect(() => setToken("x")).not.toThrow();
    expect(headers(false)).toEqual({});
  });
});
