import type { ReactNode } from "react";

export type RouteId = "restore" | "queue" | "history" | "settings";

const NAV_ITEMS: ReadonlyArray<{ id: RouteId; label: string }> = [
  { id: "restore", label: "Restore" },
  { id: "queue", label: "Queue" },
  { id: "history", label: "History" },
  { id: "settings", label: "Settings" },
];

interface AppShellProps {
  route: RouteId;
  onNavigate: (route: RouteId) => void;
  children: ReactNode;
}

export function AppShell({ route, onNavigate, children }: AppShellProps) {
  return (
    <div className="app-frame">
      <a
        className="skip-link"
        href="#main-content"
        onClick={(event) => {
          event.preventDefault();
          const main = document.getElementById("main-content");
          if (main) {
            main.focus();
          }
        }}
      >
        Skip to content
      </a>
      <aside className="app-rail">
        <div className="rail-brand">
          <span className="rail-title">Melomae</span>
        </div>
        <nav aria-label="Primary" className="rail-nav">
          <ul className="rail-list">
            {NAV_ITEMS.map((item) => {
              const active = item.id === route;
              return (
                <li key={item.id}>
                  <button
                    type="button"
                    className={active ? "rail-item rail-item-active" : "rail-item"}
                    aria-current={active ? "page" : undefined}
                    onClick={() => onNavigate(item.id)}
                  >
                    {item.label}
                  </button>
                </li>
              );
            })}
          </ul>
        </nav>
      </aside>
      <main id="main-content" className="app-main" tabIndex={-1}>
        <div className="work-area">{children}</div>
      </main>
    </div>
  );
}
