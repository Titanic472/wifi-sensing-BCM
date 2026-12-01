"""Prosty wizualizator obecności: białe tło = ktoś jest, czarne = pusto.

Uruchomienie: python demo_visualiser/app.py
Spacja przełącza anybody_here (do testów bez sprzętu), Esc zamyka okno.
"""

import tkinter as tk

# Ustawiane później przez detektor CSI (np. z innego wątku).
anybody_here: bool = False

REFRESH_MS = 100


def update_background(root: tk.Tk) -> None:
    root.configure(bg="white" if anybody_here else "black")
    root.after(REFRESH_MS, update_background, root)


def toggle(_event=None) -> None:
    global anybody_here
    anybody_here = not anybody_here


def main() -> None:
    root = tk.Tk()
    root.title("WiFi Sensing - wizualizacja obecności - demo")
    root.geometry("600x400")
    root.bind("<space>", toggle)
    root.bind("<Escape>", lambda _e: root.destroy())
    update_background(root)
    root.mainloop()


if __name__ == "__main__":
    main()
