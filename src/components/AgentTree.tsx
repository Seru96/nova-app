import { Check, ChevronRight, CircleHelp, CircleSlash, LoaderCircle, X } from "./icons";
import { useEffect, useState } from "react";
import type { AgentNode, AgentStatus, AgentStep } from "../lib/protocol";
import type { TreeNode } from "../lib/state";

const statusNames: Record<AgentStatus, string> = {
  running: "En marcha",
  waiting_user: "Te espera",
  succeeded: "Hecho",
  failed: "Ha fallado",
  cancelled: "Cancelado",
};

function StatusIcon({ status }: { status: AgentStatus }) {
  const label = statusNames[status];
  const props = { size: 16, "aria-label": label, className: "mt-0.5 shrink-0" };
  switch (status) {
    case "running":
      return <LoaderCircle {...props} className={`${props.className} animate-spin text-accent`} />;
    case "waiting_user":
      return <CircleHelp {...props} className={`${props.className} text-warn`} />;
    case "succeeded":
      return <Check {...props} className={`${props.className} text-good`} />;
    case "failed":
      return <X {...props} className={`${props.className} text-bad`} />;
    case "cancelled":
      return <CircleSlash {...props} className={`${props.className} text-soft`} />;
  }
}

function duration(node: AgentNode): string {
  if (!node.finished_at) return "";
  const seconds = Math.max(1, Math.round((Date.parse(node.finished_at) - Date.parse(node.started_at)) / 1000));
  return `, ${elapsed(seconds)}`;
}

function elapsed(seconds: number): string {
  return seconds < 60 ? `${seconds} s` : `${Math.floor(seconds / 60)} min ${seconds % 60} s`;
}

function Step({ step }: { step: AgentStep }) {
  return (
    <details className="group/step text-sm">
      <summary className="flex min-h-9 list-none items-center gap-2 py-1 [&::-webkit-details-marker]:hidden">
        <ChevronRight size={14} className="shrink-0 text-soft group-open/step:rotate-90" aria-hidden />
        <code className={`shrink-0 font-mono text-xs ${step.ok === false ? "text-bad" : "text-soft"}`}>{step.tool}</code>
        <span className="truncate">{step.thought || step.input}</span>
        {step.ok === false && <span className="ml-auto shrink-0 text-xs text-bad">falló</span>}
        {step.ok === null && <LoaderCircle size={14} className="ml-auto shrink-0 animate-spin text-soft" aria-label="En curso" />}
      </summary>
      <div className="space-y-2 pb-2 pl-[22px]">
        {step.thought && <p className="text-soft">{step.thought}</p>}
        {step.input && <Block label="Entrada" text={step.input} />}
        {step.output && <Block label={step.ok === false ? "Error" : "Salida"} text={step.output} />}
      </div>
    </details>
  );
}

/** Lo que hace entre un paso y otro, con el tiempo que lleva. */
function Activity({ text, since }: { text: string; since: string }) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, []);
  const seconds = Math.floor((now - Date.parse(since)) / 1000);
  return (
    <p className="flex min-h-9 items-center gap-2 py-1 text-sm text-soft">
      <LoaderCircle size={14} className="shrink-0 animate-spin" aria-hidden />
      <span role="status">{text}</span>
      {seconds >= 5 && <span className="ml-auto shrink-0 text-xs tabular-nums">{elapsed(seconds)}</span>}
    </p>
  );
}

function Block({ label, text }: { label: string; text: string }) {
  return (
    <div>
      <p className="text-xs text-soft">{label}</p>
      <pre className="mt-1 max-h-64 overflow-auto rounded-lg bg-side p-3 font-mono text-xs break-words whitespace-pre-wrap">{text}</pre>
    </div>
  );
}

/** Un objetivo, sus pasos y los subobjetivos que ha delegado. */
export function AgentTree({ tree, root = true }: { tree: TreeNode; root?: boolean }) {
  const { node, children } = tree;
  const alive = node.status === "running" || node.status === "waiting_user";
  return (
    <details open={alive || node.status === "failed"} className="group/node">
      <summary className="flex min-h-10 list-none items-start gap-2 py-2 [&::-webkit-details-marker]:hidden">
        <StatusIcon status={node.status} />
        <span className="min-w-0 flex-1">
          {/* El objetivo entero es el mensaje que hay justo encima. */}
          {!root && <span className="block text-sm font-medium break-words">{node.goal}</span>}
          <span className={`block text-soft ${root ? "text-sm" : "text-xs"}`}>
            {statusNames[node.status]}
            {duration(node)}, {node.steps.length === 1 ? "1 paso" : `${node.steps.length} pasos`}
            {node.engine && `, ${node.engine}`}
          </span>
        </span>
        <ChevronRight size={16} className="mt-0.5 shrink-0 text-soft group-open/node:rotate-90" aria-hidden />
      </summary>
      <div className="ml-[7px] border-l border-line pl-4">
        {node.steps.map((step, index) => (
          <Step key={index} step={step} />
        ))}
        {children.map((child) => (
          <AgentTree key={child.node.id} tree={child} root={false} />
        ))}
        {alive && node.activity && <Activity key={node.activity.since} {...node.activity} />}
        {!root && node.status === "failed" && node.result && <p className="py-2 text-sm text-bad">{node.result}</p>}
      </div>
    </details>
  );
}
