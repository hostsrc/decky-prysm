import { useState, useEffect, useCallback } from "react";
import { addEventListener, definePlugin, removeEventListener, toaster } from "@decky/api";
import { PanelSection, PanelSectionRow, Field } from "@decky/ui";
import { FaProjectDiagram } from "react-icons/fa";

import { HelpPanel } from "./components/HelpPanel";
import { ViewerPanel } from "./components/ViewerPanel";
import { usePrysmStatus } from "./hooks/usePrysmStatus";
import { getSettings, getStatus, type PrysmSettings } from "./lib/backend";
import { setKeepAwake } from "./lib/keepAwake";

function PrysmRoot() {
  const { status, loading, refresh } = usePrysmStatus();
  const [settings, setSettings] = useState<PrysmSettings | null>(null);

  const refreshSettings = useCallback(async () => {
    try {
      setSettings(await getSettings());
    } catch {
      // Backend not ready
    }
  }, []);

  useEffect(() => {
    refreshSettings();
  }, [refreshSettings]);

  if (loading || !settings) {
    return (
      <PanelSection title="Prysm">
        <PanelSectionRow>
          <Field label="Status">Loading...</Field>
        </PanelSectionRow>
      </PanelSection>
    );
  }

  return (
    <>
      <PanelSection title="PRYSM">
        <ViewerPanel
          status={status}
          settings={settings}
          onRefresh={refresh}
          onSettingsRefresh={refreshSettings}
        />
      </PanelSection>
      <HelpPanel />
    </>
  );
}

export default definePlugin(() => {
  // Sent when automatic recovery gives up. Registered here, not in the panel,
  // so the toast also shows while the user is in a game with the QAM closed.
  const onStreamError = (message: string) => toaster.toast({ title: "Prysm", body: message });
  addEventListener<[string]>("stream_error", onStreamError);

  // The backend says when someone is watching; hold Steam's suspend blocker
  // meanwhile (lib/keepAwake.ts). Also sync once, in case the UI reloaded mid-stream.
  const onAwakeChanged = (on: boolean) => setKeepAwake(on);
  addEventListener<[boolean]>("awake_changed", onAwakeChanged);
  getStatus()
    .then((status) => setKeepAwake(status.awake))
    .catch(() => {});

  return {
    name: "Prysm",
    content: <PrysmRoot />,
    icon: <FaProjectDiagram />,
    onDismount() {
      removeEventListener("stream_error", onStreamError);
      removeEventListener("awake_changed", onAwakeChanged);
      setKeepAwake(false);
    },
  };
});
