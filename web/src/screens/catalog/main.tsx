import { useLayoutEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { applyValues, values } from "../../core";
import { Catalog } from "./Catalog";
import "./catalog.css";
import { altValues } from "./values-alt";

const params = new URLSearchParams(location.search);
const chosen = params.get("values") === "alt" ? altValues : values;
const dark = matchMedia("(prefers-color-scheme: dark)");
const systemTheme = () => (dark.matches ? "github-dark" : "github-light");
const themeOf = (choice: string) => (choice === "system" ? systemTheme() : choice);
const first = params.get("theme") ?? "system";

// before the first draw, so the page never opens in the wrong theme
applyValues(chosen, themeOf(first));

function App() {
  const [theme, setTheme] = useState(first);
  const [system, setSystem] = useState(systemTheme());
  useLayoutEffect(() => {
    const on = () => setSystem(systemTheme());
    dark.addEventListener("change", on);
    return () => dark.removeEventListener("change", on);
  }, []);
  const id = theme === "system" ? system : theme;
  useLayoutEffect(() => applyValues(chosen, id), [id]);
  return <Catalog theme={theme} onTheme={setTheme} alt={chosen === altValues} />;
}

const root = document.getElementById("root");
if (root) createRoot(root).render(<App />);
