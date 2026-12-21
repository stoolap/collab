type ThemeChoice = "system" | "light" | "dark";

interface Window {
  // Installed by the classic head script before the live module runs.
  collabTheme: {
    snapshot(): Readonly<{ choice: ThemeChoice; dark: boolean; next: ThemeChoice }>;
    subscribe(changed: () => void): () => void;
    advance(): void;
  };
}
