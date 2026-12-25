import { createContext, useCallback, useContext, useRef, useState, type FormEvent, type ReactNode } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { ApiError, api } from "../../lib/api";
import { useAuth } from "../../lib/auth";
import type { Session } from "../../lib/types";
import { Dialog } from "../ui/dialog";
import { Button } from "../ui/button";
import { Field, Input } from "../ui/form";
import { errorMessage } from "../ui/feedback";

type Run = <T>(action: () => Promise<T>) => Promise<T>;
const Ctx = createContext<Run | null>(null);

/**
 * Wraps sensitive actions: when the server answers `reauth-required`, asks for
 * the password (or an MFA code) again, then retries the action once.
 */
export function ReauthProvider({ children }: { children: ReactNode }) {
  const { session } = useAuth();
  const qc = useQueryClient();
  const [open, setOpen] = useState(false);
  const [secret, setSecret] = useState("");
  const [useCode, setUseCode] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState(false);
  const waiter = useRef<{ resolve(): void; reject(e: unknown): void } | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);

  const ask = useCallback(() => {
    setSecret("");
    setError(null);
    setUseCode(false);
    setOpen(true);
    return new Promise<void>((resolve, reject) => {
      waiter.current = { resolve, reject };
    });
  }, []);

  const run = useCallback<Run>(
    async (action) => {
      try {
        return await action();
      } catch (e) {
        if (!(e instanceof ApiError && e.code === "reauth-required")) throw e;
        await ask();
        return await action();
      }
    },
    [ask],
  );

  async function submit(e: FormEvent) {
    e.preventDefault();
    setPending(true);
    setError(null);
    try {
      const r = await api<{ reauth_until: string }>("/auth/reauth", {
        method: "POST",
        body: useCode ? { code: secret.trim() } : { password: secret },
      });
      const s = qc.getQueryData<Session | null>(["session"]);
      if (s) qc.setQueryData(["session"], { ...s, reauth_until: r.reauth_until });
      setOpen(false);
      setSecret("");
      waiter.current?.resolve();
      waiter.current = null;
    } catch (err) {
      setError(err instanceof ApiError && err.status === 401 ? "That was not correct." : errorMessage(err));
    } finally {
      setPending(false);
    }
  }

  function cancel(next: boolean) {
    if (next) return;
    setOpen(false);
    waiter.current?.reject(new ApiError(403, "reauth-cancelled", "Confirmation cancelled."));
    waiter.current = null;
  }

  return (
    <Ctx.Provider value={run}>
      {children}
      <Dialog
        initialFocus={inputRef}
        open={open}
        onOpenChange={cancel}
        title="Confirm it is you"
        description="This action needs your password again. It stays confirmed for 5 minutes."
      >
        <form onSubmit={submit} className="space-y-4">
          <Field label={useCode ? "Authentication code" : "Password"} error={error}>
            {({ id, describedBy, invalid }) => (
              <Input
                id={id}
                type={useCode ? "text" : "password"}
                inputMode={useCode ? "numeric" : undefined}
                autoComplete={useCode ? "one-time-code" : "current-password"}
                value={secret}
                onChange={(e) => setSecret(e.target.value)}
                aria-describedby={describedBy}
                aria-invalid={invalid}
                ref={inputRef}
                required
              />
            )}
          </Field>
          <div className="flex items-center justify-between gap-2">
            {session?.user.mfa_enabled ? (
              <button type="button" className="text-xs text-primary hover:underline" onClick={() => setUseCode(!useCode)}>
                {useCode ? "Use my password instead" : "Use an authentication code instead"}
              </button>
            ) : (
              <span />
            )}
            <Button type="submit" variant="primary" disabled={pending || !secret}>
              {pending ? "Checking…" : "Confirm"}
            </Button>
          </div>
        </form>
      </Dialog>
    </Ctx.Provider>
  );
}

export function useReauth(): Run {
  const v = useContext(Ctx);
  if (!v) throw new Error("useReauth outside ReauthProvider");
  return v;
}
