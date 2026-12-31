// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
import { HelpTip } from "../../components/HelpTip";
import { VERDICT_META, VERDICT_ORDER } from "./triageModel";
import { VerdictShape } from "./VerdictShape";

/**
 * The single legend tooltip of the Restore screen. Delegates open, close,
 * focus, aria-describedby, hover grace delay, and viewport clamping to HelpTip.
 */
export function EstimateLegendTip() {
  return (
    <HelpTip
      id="tip-estimate-legend"
      label="Estimate"
      popupClassName="restore-legend-popup"
    >
      <span className="restore-legend-list" role="list">
        {VERDICT_ORDER.map((verdict) => {
          const meta = VERDICT_META[verdict];
          return (
            <span key={verdict} className="restore-legend-item" role="listitem">
              <span className={`restore-legend-label restore-tone-${meta.tone}`}>
                <VerdictShape verdict={verdict} />
                <span>{meta.label}</span>
              </span>
              <span className="restore-legend-text">{meta.explanation}</span>
            </span>
          );
        })}
      </span>
    </HelpTip>
  );
}
