import React from "react";
import { Button } from "./kit";

type ErrorBoundaryProps = { children: React.ReactNode };
type ErrorBoundaryState = { message: string | null };

export class ErrorBoundary extends React.Component<ErrorBoundaryProps, ErrorBoundaryState> {
  override state: ErrorBoundaryState = { message: null };

  static getDerivedStateFromError(error: unknown): ErrorBoundaryState {
    const message = error instanceof Error ? error.message : String(error);
    return { message: message || "An unexpected interface error occurred." };
  }

  override componentDidCatch(error: unknown) {
    console.error("Unhandled interface error:", error);
  }

  override render() {
    if (this.state.message === null) return this.props.children;
    return (
      <div className="app-loading">
        <div className="app-fatal">
          <div className="app-fatal-title">Donder hit an unexpected error</div>
          <div className="app-fatal-message">{this.state.message}</div>
          <Button onClick={() => { window.location.reload(); }}>Reload</Button>
        </div>
      </div>
    );
  }
}
