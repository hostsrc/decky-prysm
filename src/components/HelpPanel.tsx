import { ButtonItem, Navigation, PanelSection, PanelSectionRow } from "@decky/ui";

import { DISCORD_URL, GUIDE_URL, ISSUES_URL } from "../lib/links";

const LINKS = [
  { label: "Streaming guide", url: GUIDE_URL },
  { label: "Report a problem", url: ISSUES_URL },
  { label: "Discord", url: DISCORD_URL },
];

/** Opens the guide, GitHub issues and the community Discord in the Deck's browser. */
export function HelpPanel() {
  return (
    <PanelSection title="HELP">
      {LINKS.map(({ label, url }) => (
        <PanelSectionRow key={url}>
          <ButtonItem layout="below" onClick={() => Navigation.NavigateToExternalWeb(url)}>
            {label}
          </ButtonItem>
        </PanelSectionRow>
      ))}
    </PanelSection>
  );
}
