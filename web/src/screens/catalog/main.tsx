import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { applyValues, values } from "../../core";
import { Catalog } from "./Catalog";
import "./catalog.css";
import { altValues } from "./values-alt";

const alt = new URLSearchParams(location.search).get("values") === "alt";
const dark = matchMedia("(prefers-color-scheme: dark)");

function App() {
  const [theme, setTheme] = useState(new URLSearchParams(location.search).get("theme") ?? "system");
  const [system, setSystem] = useState(dark.matches ? "github-dark" : "github-light");
  useEffect(() => {
    const on = () => setSystem(dark.matches ? "github-dark" : "github-light");
    dark.addEventListener("change", on);
    return () => dark.removeEventListener("change", on);
  }, []);
  const id = theme === "system" ? system : theme;
  useEffect(() => applyValues(alt ? altValues : values, id), [id]);
  return <Catalog theme={theme} onTheme={setTheme} alt={alt} />;
}

const root = document.getElementById("root");
if (root) createRoot(root).render(<App />);
