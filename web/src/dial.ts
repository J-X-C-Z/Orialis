import type { Schedule } from "./api";
import { escape } from "./ui";

const SIZE = 300;
const C = SIZE / 2;
const BASE = 112; // radius of the innermost event lane
const LANE = 13;

function point(minutes: number, radius: number): [number, number] {
  const angle = (minutes / 1440) * Math.PI * 2 - Math.PI / 2;
  return [C + radius * Math.cos(angle), C + radius * Math.sin(angle)];
}

function arc(from: number, to: number, radius: number): string {
  const [x1, y1] = point(from, radius);
  const [x2, y2] = point(Math.max(from + 1, to), radius);
  const large = to - from > 720 ? 1 : 0;
  return `M${x1.toFixed(2)} ${y1.toFixed(2)}A${radius} ${radius} 0 ${large} 1 ${x2.toFixed(2)} ${y2.toFixed(2)}`;
}

/**
 * A 24-hour halo: today's timed schedules as arcs (overlaps move outward to
 * a new lane), all-day schedules as the faint outer ring, and a needle at now.
 */
export function dayDial(events: Schedule[], now: Date): string {
  const dayStart = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const lanes: number[] = [];
  const arcs: string[] = [];
  const timed = events.filter((event) => !event.allDay);
  const allDay = events.filter((event) => event.allDay);
  for (const event of timed) {
    const from = Math.max(0, (Date.parse(event.startAt) - dayStart) / 60000);
    const to = Math.min(1440, (Date.parse(event.endAt) - dayStart) / 60000);
    if (to <= from) continue;
    let lane = lanes.findIndex((end) => end <= from);
    if (lane < 0) lane = lanes.length < 3 ? lanes.length : lanes.indexOf(Math.min(...lanes));
    lanes[lane] = to;
    const length = ((to - from) / 1440) * Math.PI * 2 * (BASE + lane * LANE);
    arcs.push(
      `<path class="dial-arc${event.important ? " important" : ""}" d="${arc(from, to, BASE + lane * LANE)}" style="--len:${length.toFixed(1)}"><title>${escape(event.title)}</title></path>`,
    );
  }
  const ticks = Array.from({ length: 24 }, (_, hour) => {
    const [x1, y1] = point(hour * 60, 92);
    const [x2, y2] = point(hour * 60, hour % 6 ? 96 : 99);
    return `<line class="dial-tick${hour % 6 ? "" : " major"}" x1="${x1.toFixed(1)}" y1="${y1.toFixed(1)}" x2="${x2.toFixed(1)}" y2="${y2.toFixed(1)}"/>`;
  }).join("");
  const labels = [0, 6, 12, 18]
    .map((hour) => {
      const [x, y] = point(hour * 60, 82);
      return `<text class="dial-hour" x="${x.toFixed(1)}" y="${y.toFixed(1)}">${hour}</text>`;
    })
    .join("");
  const minute = now.getHours() * 60 + now.getMinutes();
  const [nx1, ny1] = point(minute, 64);
  const [nx2, ny2] = point(minute, BASE + 3 * LANE + 6);
  const clock = `${String(now.getHours()).padStart(2, "0")}:${String(now.getMinutes()).padStart(2, "0")}`;
  const outer = BASE + 3 * LANE + 10;
  return `<figure class="dial"><svg viewBox="0 0 ${SIZE} ${SIZE}" role="img" aria-label="现在 ${clock}，今天 ${timed.length} 项定时日程${allDay.length ? `，${allDay.length} 项全天日程` : ""}">
<circle class="dial-track" cx="${C}" cy="${C}" r="${BASE}"/>
<circle class="dial-past" cx="${C}" cy="${C}" r="${BASE - 8}" pathLength="1440" stroke-dasharray="${minute} 1440" transform="rotate(-90 ${C} ${C})"/>
${allDay.length ? `<circle class="dial-allday" cx="${C}" cy="${C}" r="${outer}"/>` : ""}
${ticks}${labels}${arcs.join("")}
<line class="dial-needle" x1="${nx1.toFixed(1)}" y1="${ny1.toFixed(1)}" x2="${nx2.toFixed(1)}" y2="${ny2.toFixed(1)}"/>
<circle class="dial-sun" cx="${nx2.toFixed(1)}" cy="${ny2.toFixed(1)}" r="4.5"/>
<text class="dial-clock" x="${C}" y="${C + 4}">${clock}</text>
<text class="dial-caption" x="${C}" y="${C + 26}">${allDay.length ? `另有 ${allDay.length} 项全天` : "现在"}</text>
</svg></figure>`;
}
