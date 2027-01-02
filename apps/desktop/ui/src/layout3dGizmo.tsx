import type { Camera3d } from "./contracts/protocol";
import { basis, type Preset } from "./layout3dCamera";

export function AxisGizmo({ camera, snap }: { camera: Camera3d; snap: (preset: Preset) => void }) {
  const { right, up } = basis(camera);
  const colors = ["#ff8798", "#61e6ae", "#7cbaff"];
  return <div className="axis-gizmo" role="group" aria-label="Orientation">
    <svg viewBox="-40 -40 80 80" aria-hidden="true">
      {["X", "Y", "Z"].map((name, i) => <g key={name} fill={colors[i]}>
        <line x2={right[i]*27} y2={-up[i]*27} stroke={colors[i]} strokeWidth="2" />
        <text textAnchor="middle" x={right[i]*34} y={4-up[i]*34}>{name}</text>
      </g>)}
      <circle r="2.5" fill="white" />
    </svg>
    <div>{(["Top", "X-Cut", "Y-Cut", "Iso"] as const).map((name, i) =>
      <button key={name} title={"Snap to " + name} onClick={() => snap(name)}>{["+Z", "+X", "+Y", "Iso"][i]}</button>)}</div>
  </div>;
}
