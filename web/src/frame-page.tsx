import { useEffect, useLayoutEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import registry from "../registry.json";
import { applyValues, values } from "./core";
import { parseRecording, type RecordedMessage } from "./link";
import { DayFrame } from "./screens/frame/DayFrame";
import "./screens/frame/frame.css";
import { FrameDemo } from "./screens/frame/FrameDemo";

// the Paper Kite day (1973), played by `?day`
const DAY = new URL("../fixtures/paper-kite.jsonl", import.meta.url);

const params = new URLSearchParams(location.search);
const dark = matchMedia("(prefers-color-scheme: dark)");
const systemTheme = () => (dark.matches ? "github-dark" : "github-light");
const themeOf = (choice: string) => (choice === "system" ? systemTheme() : choice);
const first = params.get("theme") ?? "system";
const desk = params.get("desk");

// before the first draw, so the page never opens in the wrong theme
applyValues(values, themeOf(first));

function App() {
  const [theme, setTheme] = useState(first);
  const [system, setSystem] = useState(systemTheme());
  useLayoutEffect(() => {
    const on = () => setSystem(systemTheme());
    dark.addEventListener("change", on);
    return () => dark.removeEventListener("change", on);
  }, []);
  const id = theme === "system" ? system : theme;
  useLayoutEffect(() => applyValues(values, id), [id]);
  if (!params.has("day")) return <FrameDemo theme={theme} onTheme={setTheme} desk={desk ? Number(desk) : null} />;
  return <Day theme={theme} onTheme={setTheme} />;
}

function Day({ theme, onTheme }: { theme: string; onTheme: (t: string) => void }) {
  const [day, setDay] = useState<RecordedMessage[] | string>();
  useEffect(() => {
    fetch(DAY).then((r) => (r.ok ? r.text() : Promise.reject(new Error(`${r.status} ${r.statusText}`))))
      .then((text) => setDay([...parseRecording(text)]), (e: unknown) => setDay(`The recording did not load: ${String(e)}`));
  }, []);
  if (typeof day === "string") return <p className="c-root" role="alert">{day}</p>;
  return day ? <DayFrame registry={registry} messages={day} theme={theme} onTheme={onTheme} /> : null;
}

const root = document.getElementById("root");
if (root) createRoot(root).render(<App />);
