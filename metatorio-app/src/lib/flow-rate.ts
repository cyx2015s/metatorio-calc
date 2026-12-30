import { isEnergyFlow } from './dual-var.ts';
import { compactNumber } from './format.ts';
import { rateFactor, rateUnit } from './target-rate.ts';
import type { DualVar, TimeScale } from './runtime/types';

function magnitude(value: number): string {
  const shown = compactNumber(value);
  return value !== 0 && shown === '0' ? value.toExponential(3) : shown;
}

/** Absolute physical rate. Sign belongs to the port, edge or order.
 * A power is already per second, independent of the project's clock. */
export function rateMagnitude(flow: DualVar, amount: number, scale: TimeScale): string {
  const value = Math.abs(amount);
  if (isEnergyFlow(flow)) {
    if (value >= 1e12) return `${magnitude(value)}W`;
    if (value >= 1e9) return `${magnitude(value / 1e9)} GW`;
    if (value >= 1e6) return `${magnitude(value / 1e6)} MW`;
    if (value >= 1e3) return `${magnitude(value / 1e3)} kW`;
    return `${magnitude(value)} W`;
  }
  const unit = flow === 'RocketWeightCapacity' ? ' g' : flow === 'RocketSlotCapacity' ? ' 槽' : '';
  return `${magnitude(value * rateFactor(scale))}${unit}${rateUnit(scale)}`;
}
