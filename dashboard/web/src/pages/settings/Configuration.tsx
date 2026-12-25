import { useSelectedApp } from "../../lib/app-context";
import { useConfig } from "../../lib/queries";
import { Card, CardBody, CardHeader } from "../../components/ui/card";
import { StatusBadge } from "../../components/ui/badge";
import { Select } from "../../components/ui/form";
import { Alert, ErrorState, LoadingRows } from "../../components/ui/feedback";
import { Guard } from "./SettingsLayout";

export function ConfigurationSettings() {
  return (
    <Guard perm="config.read">
      <ConfigView />
    </Guard>
  );
}

function ConfigView() {
  const { apps, app, setApp } = useSelectedApp();
  const q = useConfig(app);
  const v = q.data?.validation;
  return (
    <Card>
      <CardHeader
        title="Vaultline configuration"
        description={q.data?.path ? <span className="font-mono">{q.data.path}</span> : "As read by Vaultline on the server."}
        actions={
          apps.length > 1 && (
            <Select aria-label="Application" value={app ?? ""} onChange={(e) => setApp(e.target.value)} className="w-40">
              {apps.map((a) => (
                <option key={a}>{a}</option>
              ))}
            </Select>
          )
        }
      />
      <CardBody className="space-y-4">
        <Alert tone="info" title="Read-only">
          Edit the configuration file on the host, then check it with <code className="font-mono text-xs">vaultline validate</code>.
          The dashboard never changes it. Secrets are referenced by environment variable name and are not shown.
        </Alert>
        {q.isPending ? (
          <LoadingRows rows={8} />
        ) : q.isError ? (
          <ErrorState error={q.error} onRetry={() => void q.refetch()} />
        ) : (
          <>
            <div className="flex flex-wrap items-center gap-2">
              <StatusBadge tone={v?.valid ? "ok" : "fail"} label={v?.valid ? "Valid" : "Invalid"} />
              {v?.version !== undefined && <span className="text-xs text-fg-muted">Schema version {v.version}</span>}
            </div>
            {v && v.errors.length > 0 && (
              <Alert tone="fail" title="Errors">
                <ul className="list-disc pl-4">
                  {v.errors.map((e, i) => (
                    <li key={i}>
                      <code className="font-mono text-xs">{e.path}</code>: {e.message}
                    </li>
                  ))}
                </ul>
              </Alert>
            )}
            {v && v.warnings.length > 0 && (
              <Alert tone="warn" title="Warnings">
                <ul className="list-disc pl-4">
                  {v.warnings.map((w, i) => (
                    <li key={i}>{w}</li>
                  ))}
                </ul>
              </Alert>
            )}
            <pre
              // A scrollable region must be reachable by keyboard (WCAG 2.1.1).
              // eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex
              tabIndex={0}
              aria-label={`Configuration of ${app ?? ""}`}
              className="max-h-[32rem] overflow-auto rounded-md border border-border bg-surface p-3 font-mono text-xs leading-relaxed text-fg"
            >
              {q.data.text}
            </pre>
          </>
        )}
      </CardBody>
    </Card>
  );
}
