import { useEffect, useState } from "preact/hooks";
import { api } from "../api";
import { Card } from "../components/bits";
import { ago, pct } from "../format";
import { useDash } from "../state";
import type { AgentsResponse } from "../types";

export function AgentsPage() {
  const { navigate } = useDash();
  const [data, setData] = useState<AgentsResponse | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    const load = () =>
      api
        .agents()
        .then((d) => !cancelled && setData(d))
        .catch((e: Error) => !cancelled && setError(e.message));
    load();
    const timer = setInterval(load, 30000);
    return () => {
      cancelled = true;
      clearInterval(timer);
    };
  }, []);

  if (error) return <p class="error">{`Could not load: ${error}`}</p>;
  if (!data) return <p class="muted">Loading</p>;
  return (
    <>
      <div class="head">
        <h1>Vantage points</h1>
        <span class="muted small">{`${data.agents.length} agents`}</span>
      </div>
      {data.agents.length ? null : <p class="muted">No agents are configured.</p>}
      {data.agents.map((agent) => (
        <Card key={agent.name} title={agent.name}>
          <div class="muted small">
            {`key ${agent.fingerprint}, tags ${agent.tags.join(", ") || "none"}, `}
            {agent.last_ms === null ? "never reported" : `last report ${ago(agent.last_ms, data.now)}`}
          </div>
          {agent.vantages.length ? (
            <div class="scroll-x">
            <table class="vantages">
              <thead>
                <tr>
                  <th>Target</th>
                  <th>Series</th>
                  <th>Last step</th>
                  <th>Loss (3h)</th>
                </tr>
              </thead>
              <tbody>
                {agent.vantages.map((v) => (
                  <tr key={v.series}>
                    <td>
                      <a
                        href="#"
                        onClick={(e) => {
                          e.preventDefault();
                          navigate({ page: "target", target: v.target });
                        }}
                      >
                        {v.target}
                      </a>
                    </td>
                    <td>{v.series}</td>
                    <td>{v.last_ms === null ? "none yet" : ago(v.last_ms, data.now)}</td>
                    <td>{v.sent ? pct(1 - v.received / v.sent) : "-"}</td>
                  </tr>
                ))}
              </tbody>
            </table>
            </div>
          ) : (
            <p class="muted">No targets match its tags.</p>
          )}
        </Card>
      ))}
    </>
  );
}
