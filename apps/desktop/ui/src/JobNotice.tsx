import { friendlyError } from "./friendlyError";
import { HttpError } from "./transport/client";

export type JobNotice = {
  status?: "conflict" | "cancelled" | "idle";
  error?: string;
};

export function isCancelled(value: unknown) {
  if (value && typeof value === "object") {
    if ("cancelled" in value && value.cancelled === true) return true;
    if ("error" in value && value.error) value = value.error;
    else if ("detail" in value) value = value.detail;
    else if ("message" in value) value = value.message;
  }
  const message = String(value).trim();
  return /\bcancell?ed(?: by (?:the )?user)?[.!]?$/i.test(message) && !/\b(?:not|cannot)(?: be)? cancell?ed\b/i.test(message);
}

export function jobFailure(e: unknown): JobNotice {
  if (e instanceof HttpError && e.status === 409) return { status: "conflict" };
  return isCancelled(e) ? { status: "cancelled" } : { error: friendlyError(e) };
}

// After a conflict there is no pending run promise to deliver the final state.
export async function recoverJob(cancel: () => Promise<{ cancelled: boolean }>): Promise<JobNotice> {
  try {
    return { status: (await cancel()).cancelled ? "cancelled" : "idle" };
  } catch (e) {
    return isCancelled(e) ? { status: "cancelled" } : { status: "conflict", error: friendlyError(e) };
  }
}

export function JobNotice({ status, error, job, stopping, cancel }: JobNotice & {
  job: string; stopping?: boolean; cancel: () => void;
}) {
  return <>
    {status === "conflict" && <div className="job-conflict" role="status">
      {job} is already running for this project.
      <button type="button" disabled={stopping} onClick={cancel}>{stopping ? "Cancelling…" : "Cancel Running Job"}</button>
    </div>}
    {status === "cancelled" && <span className="muted" role="status">Cancelled</span>}
    {status === "idle" && <span className="muted" role="status">The job has already ended.</span>}
    {error && <div className="error" role="alert">{error}</div>}
  </>;
}
