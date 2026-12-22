/** Élément par id (présent dans le HTML rendu par Astro). */
export const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
