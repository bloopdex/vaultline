import { useEffect, useMemo, useState, type ReactNode } from "react";
import { useSearchParams } from "react-router";
import { useQueryClient } from "@tanstack/react-query";
import { Check, Eye, Lock, RotateCcw, ShieldAlert, TriangleAlert } from "lucide-react";
import { useSelectedApp } from "../lib/app-context";
import { useAuth } from "../lib/auth";
import { api, enc, ApiError } from "../lib/api";
import { invalidateApp, keys, useOperation, useSnapshots, useSystem } from "../lib/queries";
import { bytes, absoluteTime, isFuture } from "../lib/format";
import type { Operation, OperationRequest, RestoreResult } from "../lib/types";
import { cn } from "../lib/cn";
import { PageHeader } from "../components/ui/page";
import { Card, CardBody, CardHeader } from "../components/ui/card";
import { Button } from "../components/ui/button";
import { LevelBadge, StatusBadge } from "../components/ui/badge";
import { Alert, EmptyState, ErrorState, IndeterminateProgress, LoadingRows, errorMessage } from "../components/ui/feedback";
import { Checkbox, Field, Input, Select, Textarea } from "../components/ui/form";
import { CopyId, Time } from "../components/ui/data";
import { useReauth } from "../components/layout/reauth";

const STEPS = ["Application", "Snapshot", "Scope", "Preview", "Confirm", "Result"] as const;
type Overwrite = "never" | "if-newer" | "always";

function Stepper({ step }: { step: number }) {
  return (
    <ol className="mb-6 flex flex-wrap gap-x-1 gap-y-2" aria-label="Restore steps">
      {STEPS.map((name, i) => (
        <li key={name} aria-current={i === step ? "step" : undefined} className="flex items-center gap-1">
          <span
            className={cn(
              "flex size-6 items-center justify-center rounded-full border text-xs font-semibold",
              i < step && "border-primary bg-primary text-primary-fg",
              i === step && "border-primary text-primary",
              i > step && "border-border text-fg-subtle",
            )}
          >
            {i < step ? <Check aria-hidden className="size-3.5" /> : i + 1}
          </span>
          <span className={cn("text-xs", i === step ? "font-medium text-fg" : "text-fg-muted")}>{name}</span>
          {i < STEPS.length - 1 && <span aria-hidden className="mx-1 hidden h-px w-6 bg-border sm:block" />}
        </li>
      ))}
    </ol>
  );
}

function Counts({ files }: { files: NonNullable<RestoreResult["files"]> }) {
  const items: Array<[string, number, string]> = [
    ["Create", files.create, "text-ok"],
    ["Overwrite", files.overwrite, files.overwrite ? "text-warn" : "text-fg"],
    ["Skip", files.skip, "text-fg"],
    ["Conflict", files.conflict, files.conflict ? "text-fail" : "text-fg"],
  ];
  return (
    <dl className="grid grid-cols-2 gap-3 sm:grid-cols-5">
      {items.map(([label, n, cls]) => (
        <div key={label} className="rounded-md border border-border p-3">
          <dt className="text-xs text-fg-muted">{label}</dt>
          <dd className={cn("text-lg font-semibold tabular-nums", cls)}>{n}</dd>
        </div>
      ))}
      <div className="rounded-md border border-border p-3">
        <dt className="text-xs text-fg-muted">Data</dt>
        <dd className="text-lg font-semibold tabular-nums">{bytes(files.bytes)}</dd>
      </div>
    </dl>
  );
}

/** Follows one operation to its end. */
function useFinished(id: string | null) {
  const op = useOperation(id);
  const done = op.data && op.data.state !== "running" ? op.data : null;
  return { op: op.data, done, error: op.error };
}

function opFailed(op: Operation): string | null {
  if (op.outcome === "success" && op.exit_code === 0) return null;
  return op.result?.message ?? op.error ?? `The operation ended as ${op.outcome ?? "unknown"} (exit ${op.exit_code ?? "?"}).`;
}

function RestoreFlow() {
  const { apps, app: defaultApp } = useSelectedApp();
  const { can, session } = useAuth();
  const system = useSystem();
  const reauth = useReauth();
  const qc = useQueryClient();
  const [params] = useSearchParams();
  const [step, setStep] = useState(0);
  const [app, setApp] = useState<string | undefined>(undefined);
  const chosenApp = app ?? defaultApp;
  const [snapshot, setSnapshot] = useState<string>(params.get("snapshot") ?? "latest");
  const [source, setSource] = useState("");
  const [includeText, setIncludeText] = useState("");
  const [overwrite, setOverwrite] = useState<Overwrite>("never");
  const [previewId, setPreviewId] = useState<string | null>(null);
  const [runId, setRunId] = useState<string | null>(null);
  const [startError, setStartError] = useState<unknown>(null);
  const [typed, setTyped] = useState("");
  const [ack, setAck] = useState(false);
  const [busy, setBusy] = useState(false);
  const snapshots = useSnapshots(chosenApp);
  const preview = useFinished(previewId);
  const run = useFinished(runId);

  const list = useMemo(
    () => [...(snapshots.data?.snapshots ?? [])].sort((a, b) => b.timestamp.localeCompare(a.timestamp)),
    [snapshots.data],
  );
  const chosenSnapshot = snapshot === "latest" ? list[0] : list.find((s) => s.id === snapshot);
  const sources = chosenSnapshot?.source_manifest?.entries ?? [];
  const include = includeText
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);
  const includeError = include.find((p) => p.startsWith("/") || p.split("/").includes(".."))
    ? "Paths are relative to the source and cannot contain “..”."
    : null;
  const canRun = can("restore.run");
  const canOverwrite = can("restore.overwrite");

  // A finished restore makes the app's documents stale.
  useEffect(() => {
    if (run.done && chosenApp) invalidateApp(qc, chosenApp);
  }, [run.done, chosenApp, qc]);

  function request(kind: "restore-preview" | "restore"): OperationRequest {
    return {
      kind,
      snapshot,
      ...(source ? { source } : {}),
      ...(source && include.length ? { include } : {}),
      overwrite,
      ...(kind === "restore" ? { confirm: chosenApp } : {}),
    };
  }

  async function start(kind: "restore-preview" | "restore") {
    setStartError(null);
    setBusy(true);
    try {
      const op = await (kind === "restore"
        ? reauth(() => api<Operation>(`/apps/${enc(chosenApp!)}/operations`, { method: "POST", body: request(kind) }))
        : api<Operation>(`/apps/${enc(chosenApp!)}/operations`, { method: "POST", body: request(kind) }));
      void qc.invalidateQueries({ queryKey: keys.operations });
      if (kind === "restore") {
        setRunId(op.id);
        setStep(5);
      } else {
        setPreviewId(op.id);
      }
    } catch (e) {
      if (!(e instanceof ApiError && e.code === "reauth-cancelled")) setStartError(e);
    } finally {
      setBusy(false);
    }
  }

  function resetFrom(n: number) {
    // Changing an earlier choice invalidates the preview and the confirmation.
    if (n <= 3) setPreviewId(null);
    setTyped("");
    setAck(false);
    setStartError(null);
  }

  if (system.data && !system.data.restore_staging) {
    return (
      <>
        <PageHeader title="Restore" />
        <Alert tone="warn" title="Restores are disabled on this server">
          The dashboard server was started without a restore staging directory (<code className="font-mono text-xs">--restore-staging</code>).
          Previews and restores need one. Use the CLI on the host meanwhile.
        </Alert>
      </>
    );
  }

  const result: RestoreResult | null = preview.done?.result ?? null;
  const previewFailure = preview.done ? opFailed(preview.done) : null;
  const files = result?.files;
  const nothing = files && files.create + files.overwrite === 0;
  const conflicts = files ? files.conflict > 0 : false;

  return (
    <>
      <PageHeader
        title="Restore"
        description="Bring data back from a snapshot. Destinations are those of the configuration's restore procedure; nothing is written until you confirm the last step."
      />
      <Stepper step={step} />

      {step === 0 && (
        <Card>
          <CardHeader title="Which application?" />
          <CardBody className="space-y-4">
            {apps.length === 0 ? (
              <EmptyState icon={RotateCcw} title="No applications are served" />
            ) : (
              <Field label="Application">
                {({ id }) => (
                  <Select id={id} value={chosenApp ?? ""} onChange={(e) => (setApp(e.target.value), setSnapshot("latest"), setSource(""), resetFrom(0))}>
                    {apps.map((a) => (
                      <option key={a}>{a}</option>
                    ))}
                  </Select>
                )}
              </Field>
            )}
            <Nav next={() => setStep(1)} nextDisabled={!chosenApp} />
          </CardBody>
        </Card>
      )}

      {step === 1 && (
        <Card>
          <CardHeader title="Which snapshot?" description="Prefer a snapshot verified at L3 or higher." />
          {snapshots.isPending ? (
            <LoadingRows />
          ) : snapshots.isError ? (
            <ErrorState error={snapshots.error} onRetry={() => void snapshots.refetch()} />
          ) : list.length === 0 ? (
            <EmptyState icon={RotateCcw} title="No snapshot to restore from" />
          ) : (
            <fieldset className="divide-y divide-border">
              <legend className="sr-only">Snapshot</legend>
              {[{ value: "latest", s: list[0]! }, ...list.map((s) => ({ value: s.id, s }))].map(({ value, s }) => (
                <label key={value} className="flex cursor-pointer items-center gap-3 px-4 py-2.5 hover:bg-surface">
                  <input
                    type="radio"
                    name="snapshot"
                    value={value}
                    checked={snapshot === value}
                    onChange={() => (setSnapshot(value), setSource(""), resetFrom(1))}
                    className="size-4 accent-[var(--primary)]"
                  />
                  <span className="flex min-w-0 flex-1 flex-wrap items-center gap-x-3 gap-y-1 text-sm">
                    <span className="font-medium">{value === "latest" ? "Latest" : <CopyId id={s.id} keep={24} />}</span>
                    <Time value={s.timestamp} className="text-fg-muted" />
                    <LevelBadge level={s.integrity?.highest_verified_level} />
                    {value === "latest" && <span className="text-xs text-fg-muted">resolved when the restore runs</span>}
                  </span>
                </label>
              ))}
            </fieldset>
          )}
          <CardBody>
            <Nav back={() => setStep(0)} next={() => setStep(2)} nextDisabled={list.length === 0 || (snapshot !== "latest" && !chosenSnapshot)} />
          </CardBody>
        </Card>
      )}

      {step === 2 && (
        <Card>
          <CardHeader title="What to restore?" />
          <CardBody className="space-y-4">
            <Field label="Sources" hint="All sources run the whole restore procedure. One source runs only its steps.">
              {({ id, describedBy }) => (
                <Select id={id} aria-describedby={describedBy} value={source} onChange={(e) => (setSource(e.target.value), resetFrom(2))}>
                  <option value="">All sources in the snapshot</option>
                  {sources.map((s) => (
                    <option key={s.name} value={s.name}>
                      {s.name} ({s.kind})
                    </option>
                  ))}
                </Select>
              )}
            </Field>
            {source && (
              <Field
                label="Only these paths (optional)"
                hint="One path per line, relative to the source. Empty restores the whole source."
                error={includeError}
              >
                {({ id, describedBy, invalid }) => (
                  <Textarea id={id} aria-describedby={describedBy} aria-invalid={invalid} value={includeText} onChange={(e) => (setIncludeText(e.target.value), resetFrom(2))} placeholder="invoices/2026" />
                )}
              </Field>
            )}
            <fieldset className="space-y-2">
              <legend className="text-xs font-medium">When a file already exists at the destination</legend>
              {(
                [
                  ["never", "Keep it — the restore refuses to run (safest)", true],
                  ["if-newer", "Replace it only if the snapshot's copy is newer", canOverwrite],
                  ["always", "Replace it", canOverwrite],
                ] as const
              ).map(([value, label, allowed]) => (
                <label key={value} className={cn("flex items-center gap-2 text-sm", !allowed && "opacity-50")}>
                  <input
                    type="radio"
                    name="overwrite"
                    value={value}
                    checked={overwrite === value}
                    disabled={!allowed}
                    onChange={() => (setOverwrite(value), resetFrom(2))}
                    className="size-4 accent-[var(--primary)]"
                  />
                  {label}
                </label>
              ))}
              {!canOverwrite && <p className="text-xs text-fg-muted">Replacing existing files needs an administrator, and the security setting that allows it.</p>}
            </fieldset>
            <Nav back={() => setStep(1)} next={() => setStep(3)} nextDisabled={!!includeError} />
          </CardBody>
        </Card>
      )}

      {step === 3 && (
        <Card className="border-info/40">
          <CardHeader
            title={
              <span className="flex items-center gap-2">
                <Eye aria-hidden className="size-4 text-info" /> Preview — nothing is written
              </span>
            }
            description="Vaultline plans the restore from the snapshot listing and checks every destination."
          />
          <CardBody className="space-y-4">
            <Summary app={chosenApp} snapshot={snapshot} source={source} include={include} overwrite={overwrite} />
            {!previewId && (
              <Button variant="primary" onClick={() => void start("restore-preview")} disabled={busy}>
                <Eye /> {busy ? "Starting…" : "Run preview"}
              </Button>
            )}
            {startError != null && <Alert tone="fail">{errorMessage(startError)}</Alert>}
            {previewId && !preview.done && !preview.error && (
              <div className="space-y-2" role="status">
                <p className="text-sm text-fg-muted">Planning the restore…</p>
                <IndeterminateProgress label="Preview in progress" />
              </div>
            )}
            {preview.error && <ErrorState error={preview.error} />}
            {previewFailure && (
              <Alert tone="fail" title="The preview did not succeed">
                {previewFailure}
              </Alert>
            )}
            {preview.done && !previewFailure && files && (
              <div className="space-y-4">
                <Counts files={files} />
                {conflicts && (
                  <Alert tone="fail" title={`${files.conflict} conflict${files.conflict === 1 ? "" : "s"}: the restore will be refused`}>
                    Something unexpected stands at a destination (for example a directory where a file goes). Nothing will be written
                    while conflicts remain. Clear the destination on the server, then preview again.
                  </Alert>
                )}
                {nothing && (
                  <Alert tone="warn" title="This plan restores nothing">
                    No file would be created or replaced. The destinations may already hold these files, or the configuration may
                    have no restore procedure for these sources. A restore would report success without bringing anything back.
                  </Alert>
                )}
                {files.overwrite > 0 && (
                  <Alert tone="warn" title={`${files.overwrite} existing file${files.overwrite === 1 ? "" : "s"} will be replaced`}>
                    The existing copies are replaced through a temporary file and a rename; they are not kept.
                  </Alert>
                )}
                {result?.steps && result.steps.length > 0 && (
                  <div>
                    <h3 className="mb-2 text-xs font-medium text-fg-muted">Procedure steps and destinations</h3>
                    <ol className="space-y-1">
                      {result.steps.map((s) => (
                        <li key={s.index} className="rounded-md border border-border px-3 py-2 font-mono text-xs break-all">
                          {s.index + 1}. {s.kind}: {s.detail}
                        </li>
                      ))}
                    </ol>
                  </div>
                )}
                {result?.snapshot && (
                  <p className="text-xs text-fg-muted">
                    Planned from snapshot <CopyId id={result.snapshot} keep={24} />.
                  </p>
                )}
              </div>
            )}
            <Nav
              back={() => (setStep(2), resetFrom(3))}
              next={canRun ? () => setStep(4) : undefined}
              nextLabel="Continue to confirmation"
              nextDisabled={!preview.done || !!previewFailure || conflicts || !!nothing}
            />
            {!canRun && preview.done && (
              <p className="text-xs text-fg-muted">Your role can preview restores but not run them. Ask an operator or an administrator.</p>
            )}
          </CardBody>
        </Card>
      )}

      {step === 4 && (
        <Card className="border-fail/50">
          <CardHeader
            title={
              <span className="flex items-center gap-2 text-fail">
                <ShieldAlert aria-hidden className="size-4" /> Real restore — files will be written
              </span>
            }
            description="This runs the restore procedure for real. It cannot be undone from the dashboard."
          />
          <CardBody className="space-y-4">
            <Summary app={chosenApp} snapshot={snapshot} source={source} include={include} overwrite={overwrite} />
            {files && <Counts files={files} />}
            <Field label={`Type the application name (${chosenApp}) to confirm`}>
              {({ id }) => <Input id={id} value={typed} onChange={(e) => setTyped(e.target.value)} autoComplete="off" spellCheck={false} />}
            </Field>
            <Checkbox
              checked={ack}
              onChange={setAck}
              label={
                overwrite === "never"
                  ? "I understand this writes the files listed in the preview to their destinations."
                  : "I understand this writes the files listed in the preview and replaces existing files."
              }
            />
            {isFuture(session?.reauth_until) ? (
              <p className="text-xs text-fg-muted">Identity confirmed until {absoluteTime(session?.reauth_until)}.</p>
            ) : (
              <p className="text-xs text-fg-muted">You will be asked for your password again.</p>
            )}
            {startError != null && <Alert tone="fail">{errorMessage(startError)}</Alert>}
            <div className="flex flex-wrap justify-between gap-2">
              <Button variant="secondary" onClick={() => setStep(3)}>
                Back to the preview
              </Button>
              <Button variant="danger" disabled={typed !== chosenApp || !ack || busy} onClick={() => void start("restore")}>
                <RotateCcw /> {busy ? "Starting…" : "Restore now"}
              </Button>
            </div>
          </CardBody>
        </Card>
      )}

      {step === 5 && (
        <Card>
          <CardHeader title="Restore" description={chosenApp} />
          <CardBody className="space-y-4">
            {!run.done && !run.error && (
              <div className="space-y-2" role="status">
                <StatusBadge tone="running" label="Restoring" />
                <IndeterminateProgress label="Restore in progress" />
                <p className="text-xs text-fg-muted">Vaultline does not report per-file progress. You can leave this page; the restore continues on the server.</p>
              </div>
            )}
            {run.error && <ErrorState error={run.error} title="Could not follow the restore" />}
            {run.done &&
              (opFailed(run.done) ? (
                <Alert tone="fail" title="The restore did not complete">
                  {opFailed(run.done)}
                </Alert>
              ) : (
                <Alert tone="ok" title="Restore completed">
                  {run.done.result?.files
                    ? `${run.done.result.files.create} created, ${run.done.result.files.overwrite} replaced, ${run.done.result.files.skip} skipped (${bytes(run.done.result.files.bytes)}).`
                    : "Vaultline reported success."}{" "}
                  Check the restored data before relying on it.
                </Alert>
              ))}
            {run.done?.result?.files && <Counts files={run.done.result.files} />}
            {run.done && (
              <Button
                variant="secondary"
                onClick={() => {
                  setRunId(null);
                  setPreviewId(null);
                  resetFrom(0);
                  setStep(0);
                }}
              >
                Start another restore
              </Button>
            )}
          </CardBody>
        </Card>
      )}
    </>
  );
}

function Summary({
  app,
  snapshot,
  source,
  include,
  overwrite,
}: {
  app?: string;
  snapshot: string;
  source: string;
  include: string[];
  overwrite: Overwrite;
}) {
  const row = (k: string, v: ReactNode) => (
    <div className="flex gap-2">
      <dt className="w-28 shrink-0 text-fg-muted">{k}</dt>
      <dd className="min-w-0 break-all">{v}</dd>
    </div>
  );
  return (
    <dl className="space-y-1 rounded-md border border-border bg-surface p-3 text-sm">
      {row("Application", app)}
      {row("Snapshot", snapshot === "latest" ? "Latest" : <CopyId id={snapshot} keep={24} />)}
      {row("Sources", source || "All")}
      {include.length > 0 && row("Paths", include.join(", "))}
      {row(
        "Existing files",
        overwrite === "never" ? "Kept (refuse)" : overwrite === "if-newer" ? (
          <span className="inline-flex items-center gap-1 text-warn">
            <TriangleAlert aria-hidden className="size-3.5" /> Replaced if older
          </span>
        ) : (
          <span className="inline-flex items-center gap-1 text-fail">
            <TriangleAlert aria-hidden className="size-3.5" /> Replaced
          </span>
        ),
      )}
    </dl>
  );
}

function Nav({
  back,
  next,
  nextLabel = "Continue",
  nextDisabled,
}: {
  back?(): void;
  next?(): void;
  nextLabel?: string;
  nextDisabled?: boolean;
}) {
  return (
    <div className="flex justify-between gap-2 pt-2">
      {back ? (
        <Button variant="secondary" onClick={back}>
          Back
        </Button>
      ) : (
        <span />
      )}
      {next && (
        <Button variant="primary" onClick={next} disabled={nextDisabled}>
          {nextLabel}
        </Button>
      )}
    </div>
  );
}

export function RestorePage() {
  const { can } = useAuth();
  if (can("restore.preview")) return <RestoreFlow />;
  return (
    <>
      <PageHeader title="Restore" />
      <EmptyState icon={Lock} title="Your role cannot restore">
        Restores and restore previews need the operator or administrator role.
      </EmptyState>
    </>
  );
}
