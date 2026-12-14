// Protótipo da conversa com agentes: só tela, com dados de mentira, para ajustar o desenho antes de ligar no app.
import { createRoot } from "react-dom/client";
import "../styles.css";
import "./conversa.css";
import { Prototipo } from "./Conversa";

createRoot(document.getElementById("root")!).render(<Prototipo />);
