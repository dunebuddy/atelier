import "./janela";
import "./ponteiro";
import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { JanelaSolta, ROTA_SOLTA } from "./components/JanelaSolta";
import { ouvirErrosSoltos, Quebrou } from "./components/Quebrou";
import { MenuDeContexto } from "./menuContexto";
import "./styles.css";

ouvirErrosSoltos();
// o inspetor que o OpenUI põe na tela em desenvolvimento (na versão final ele não existe): marcado como já montado
if (import.meta.env.DEV) Object.assign(globalThis, { [Symbol.for("openui.devtools.autoMount")]: true });
ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <Quebrou onde="app" global>
      {/* ?solta=<rota>: a janelinha destacada, só com aquela aba */}
      {ROTA_SOLTA ? <JanelaSolta rota={ROTA_SOLTA} /> : <App />}
      <MenuDeContexto />
    </Quebrou>
  </React.StrictMode>,
);
