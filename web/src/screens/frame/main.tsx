import { useLayoutEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { applyValues, values } from "../../core";
import "./frame.css";
import { FrameDemo } from "./FrameDemo";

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
  return <FrameDemo theme={theme} onTheme={setTheme} desk={desk ? Number(desk) : null} />;
}

const root = document.getElementById("root");
if (root) createRoot(root).render(<App />);
