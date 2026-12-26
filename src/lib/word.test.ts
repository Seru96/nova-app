import { afterEach, describe, expect, it, vi } from "vitest";
import { isPlainText } from "./documents";
import { mayEdit, mayEditText, useStore } from "../store";

describe("edición de Word", () => {
  afterEach(() => { useStore.setState(useStore.getInitialState(), true); });

  it("solo se ofrece con un ordenador compatible y un documento sincronizado", () => {
    expect(mayEdit(4, false)).toBe(false);
    expect(mayEdit(5, false)).toBe(true);
    expect(mayEdit(5, true)).toBe(false);
  });

  it("los textos piden un ordenador más nuevo y no pasan por Word", () => {
    expect(mayEditText(7, false)).toBe(false);
    expect(mayEditText(8, false)).toBe(true);
    expect(mayEditText(8, true)).toBe(false);
    expect(isPlainText({ kind: "code" })).toBe(true);
    expect(isPlainText({ kind: "document" })).toBe(false);
    expect(isPlainText({ kind: "document", path: "/a/notas.md" })).toBe(true);
    expect(isPlainText({ kind: "image" })).toBe(false);
  });

  it("mantiene el documento con cambios hasta resolver el aviso", () => {
    const leaveEditor = vi.fn<(next: () => void) => void>();
    useStore.setState({ leaveEditor, artifactId: "a", conversationId: "c" });
    const store = useStore.getState();
    store.openArtifact(null);
    store.openArtifact("otro");
    store.setView("settings");
    store.openConversation(null);
    expect(leaveEditor).toHaveBeenCalledTimes(4);
    expect(useStore.getState()).toMatchObject({ artifactId: "a", conversationId: "c", view: "chat" });
    leaveEditor.mock.calls[3]![0]();
    expect(useStore.getState()).toMatchObject({ artifactId: null, conversationId: null });
  });
});
