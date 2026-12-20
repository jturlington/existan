import { For, createMemo } from "solid-js";
import type { BoardColumn, CfdPoint } from "./types";
import { columnAccentSlug } from "./types";

const SERIES_COLORS: Record<string, string> = {
  todo: "var(--color-col-todo)",
  in_progress: "var(--color-col-progress)",
  done: "var(--color-col-done)",
  custom: "var(--color-col-custom)",
};

type Props = {
  points: CfdPoint[];
  columns: BoardColumn[];
  width?: number;
  height?: number;
};

function colorForColumn(column: BoardColumn): string {
  return SERIES_COLORS[columnAccentSlug(column.slug)] ?? SERIES_COLORS.custom!;
}

/** Zero-dependency stacked-area Cumulative Flow Diagram. */
export function CfdChart(props: Props) {
  const width = () => props.width ?? 720;
  const height = () => props.height ?? 260;
  const pad = { top: 16, right: 16, bottom: 36, left: 40 };

  const model = createMemo(() => {
    const cols = [...props.columns].sort(
      (a, b) => a.position - b.position || a.id.localeCompare(b.id),
    );
    const points = props.points;
    const innerW = width() - pad.left - pad.right;
    const innerH = height() - pad.top - pad.bottom;
    let maxTotal = 1;
    for (const point of points) {
      let total = 0;
      for (const col of cols) {
        total += Number(point.counts[col.id] ?? 0);
      }
      if (total > maxTotal) maxTotal = total;
    }
    const xAt = (index: number) => {
      if (points.length <= 1) return pad.left + innerW / 2;
      return pad.left + (index / (points.length - 1)) * innerW;
    };
    const yAt = (value: number) =>
      pad.top + innerH - (value / maxTotal) * innerH;

    const areas = cols.map((col, colIndex) => {
      const top: string[] = [];
      const bottom: string[] = [];
      points.forEach((point, index) => {
        let below = 0;
        for (let i = 0; i < colIndex; i += 1) {
          below += Number(point.counts[cols[i]!.id] ?? 0);
        }
        const value = Number(point.counts[col.id] ?? 0);
        const x = xAt(index);
        top.push(`${x},${yAt(below + value)}`);
        bottom.push(`${x},${yAt(below)}`);
      });
      const path =
        points.length === 0
          ? ""
          : `M ${top.join(" L ")} L ${bottom.reverse().join(" L ")} Z`;
      return { col, path, color: colorForColumn(col) };
    });

    const yTicks = [0, 0.5, 1].map((ratio) => ({
      y: yAt(maxTotal * ratio),
      label: String(Math.round(maxTotal * ratio)),
    }));

    const xLabels = points
      .map((point, index) => ({
        x: xAt(index),
        label: point.date.slice(5),
        show: index === 0 || index === points.length - 1 || index % 3 === 0,
      }))
      .filter((row) => row.show);

    return { areas, yTicks, xLabels, cols, maxTotal };
  });

  return (
    <div class="cfd-chart">
      <svg
        viewBox={`0 0 ${width()} ${height()}`}
        role="img"
        aria-labelledby="cfd-chart-title cfd-chart-desc"
        class="cfd-svg"
      >
        <title id="cfd-chart-title">Cumulative flow diagram</title>
        <desc id="cfd-chart-desc">
          Stacked area chart of cards in each column over the selected window.
        </desc>
        <For each={model().yTicks}>
          {(tick) => (
            <g>
              <line
                x1={pad.left}
                x2={width() - pad.right}
                y1={tick.y}
                y2={tick.y}
                class="cfd-grid"
              />
              <text
                x={pad.left - 8}
                y={tick.y + 4}
                text-anchor="end"
                class="cfd-axis-label"
              >
                {tick.label}
              </text>
            </g>
          )}
        </For>
        <For each={model().areas}>
          {(area) =>
            area.path ? (
              <path d={area.path} fill={area.color} opacity="0.85" />
            ) : null
          }
        </For>
        <For each={model().xLabels}>
          {(label) => (
            <text
              x={label.x}
              y={height() - 10}
              text-anchor="middle"
              class="cfd-axis-label"
            >
              {label.label}
            </text>
          )}
        </For>
      </svg>
      <ul class="cfd-legend" aria-label="CFD legend">
        <For each={model().cols}>
          {(col) => (
            <li>
              <span
                class="cfd-legend-swatch"
                style={{ background: colorForColumn(col) }}
                aria-hidden="true"
              />
              {col.name}
            </li>
          )}
        </For>
      </ul>
      <table class="cfd-table sr-only">
        <caption>Cumulative flow counts by date</caption>
        <thead>
          <tr>
            <th scope="col">Date</th>
            <For each={model().cols}>
              {(col) => <th scope="col">{col.name}</th>}
            </For>
          </tr>
        </thead>
        <tbody>
          <For each={props.points}>
            {(point) => (
              <tr>
                <th scope="row">{point.date}</th>
                <For each={model().cols}>
                  {(col) => <td>{point.counts[col.id] ?? 0}</td>}
                </For>
              </tr>
            )}
          </For>
        </tbody>
      </table>
    </div>
  );
}
