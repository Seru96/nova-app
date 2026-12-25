import { answerer } from "./device";
import type { ConnectionState, DeviceState, EngineStatus, ScreenStatus } from "./protocol";

/** Cómo manejaría la pantalla el ordenador conectado. Sin ello no se ofrece el botón. */
export function screenStatus(
  connection: ConnectionState | null,
  device: DeviceState | null,
  engine: EngineStatus,
): ScreenStatus | undefined {
  if (connection?.state !== "connected" || answerer(connection, device) === "device") return undefined;
  return engine.screen;
}
