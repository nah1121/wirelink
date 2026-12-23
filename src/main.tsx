import React from "react";
import ReactDOM from "react-dom/client";
import { prepare } from "./api";
import App from "./App";
import "./styles.css";
import { initTheme } from "./theme";

initTheme();
void prepare().then(() =>
  ReactDOM.createRoot(document.getElementById("root")!).render(
    <React.StrictMode>
      <App />
    </React.StrictMode>,
  ),
);
