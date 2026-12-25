import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { RouterProvider, createBrowserRouter } from "react-router";
import { setNonce } from "get-nonce";
import "./styles/index.css";
import { Providers, makeQueryClient, routes } from "./App";

// The server puts a fresh nonce in the page and its CSP; the dialogs'
// scroll-lock <style> elements carry it (react-style-singleton reads get-nonce).
const nonce = document.querySelector('meta[name="csp-nonce"]')?.getAttribute("content");
if (nonce && nonce !== "__CSP_NONCE__") setNonce(nonce);

const router = createBrowserRouter(routes);
const client = makeQueryClient();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <Providers client={client}>
      <RouterProvider router={router} />
    </Providers>
  </StrictMode>,
);
