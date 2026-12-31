# Smooth for WinRust (`winrust-custom`)

Fork de **[fursonek/smooth](https://github.com/fursonek/smooth)** adapté pour fonctionner nativement avec **[HuhDept/WinRust](https://github.com/HuhDept/WinRust)** **sans jamais relancer `explorer.exe`** et avec une empreinte RAM minimale (~25 Mo privés).

> **WinRust reste 100 % d’origine** : aucun binaire WinRust n’est modifié. Les mises à jour officielles de WinRust fonctionnent normalement sans casser Smooth.

## Installation rapide sur un PC avec WinRust (sans installer Rust)

1. Installe **[WinRust](https://github.com/HuhDept/WinRust)** normalement.
2. Ouvre **PowerShell** et exécute cette commande :

```powershell
irm https://raw.githubusercontent.com/Maryuus/smooth/winrust-custom/winrust/install-smooth-winrust.ps1 -OutFile "$env:TEMP\install-smooth-winrust.ps1"; powershell -NoProfile -ExecutionPolicy Bypass -File "$env:TEMP\install-smooth-winrust.ps1"
```

Le script télécharge automatiquement le dernier `smooth.exe` compilé depuis les **Releases** GitHub, sauvegarde la tâche planifiée `\topbar` d’origine, configure la redirection IFEO de `topbar.exe` vers `smooth.exe --winrust-ifeo`, et bascule en direct.

*(Optionnel)* Pour copier exactement tes réglages d’un PC à l’autre, copie simplement `%LOCALAPPDATA%\Smooth\config.toml`.

## Revenir à `topbar.exe` (WinRust d’origine)

```powershell
irm https://raw.githubusercontent.com/Maryuus/smooth/winrust-custom/winrust/restore-winrust-topbar.ps1 -OutFile "$env:TEMP\restore-winrust-topbar.ps1"; powershell -NoProfile -ExecutionPolicy Bypass -File "$env:TEMP\restore-winrust-topbar.ps1"
```

## Améliorations incluses sur `winrust-custom`

- **Pont WinRust natif (`--winrust` / `--winrust-ifeo`)** : fenêtre sentinelle `"topbar"` pour `rs-shell`, `reshell` et `rust-explorer --desktop`, zone de travail `SPI_SETWORKAREA` sans sous-processus, redirection vers `rust-explorer`, `rust-settings`, `rtaskmgr-win32`, `rs-launcher` (`Win+R`), snap `Win+Flèches`, nettoyage automatique des hôtes COM `explorer.exe /factory` inactifs.
- **Optimisations RAM (~25 Mo privés)** : libération des bitmaps WARP D2D au repos (`Tick::Trim`), `HostBackdropBrush` partagé, suppression de la texture bitmap d’ombre, UIA chargé uniquement à la demande, pool de threads réduit.
- **Liquid Glass & ombres vectorielles** : verre transparent `tint` de 2 % à 95 %, contraste adaptatif en temps réel selon la luminosité derrière chaque zone, ombres vectorielles GPU exactes (`ShapeVisual`) sans bords carrés.
- **Dynamic Island compacte (haut ou bas)** : horloge compacte au repos, contrôles média intégrés + égaliseur, réactive à tous les changements d’état système (volume, luminosité, mode avion, Wi-Fi, Bluetooth, chargeur/batterie, mode d’alimentation, Caps Lock, micro/caméra, sortie audio, Ne pas déranger, disposition clavier).
- **Raccourcis rétablis sans `explorer.exe`** : capture d’écran (`Fn+F6` / `Win+Shift+S` / `Impr. écran` → `ms-screenclip:`) et changement de langue clavier (`Win+Espace` + sélecteur dans Quick Settings).
- **Personnalisation de la barre** : réorganisation libre des bulles (glisser-déposer + boutons ◀ / ▶ dans **Settings → Bar → Order**) et curseur **Edge margin (`2–14 px`)**.
- **Widgets CPU & Mémoire interactifs** : clic gauche ou clic droit sur n’importe quel processus du top 6 pour basculer vers sa fenêtre, ouvrir son dossier dans `rust-explorer` ou **arrêter le processus (`End task`)** directement.
- **Wi-Fi & Bluetooth interactifs dans Quick Settings** : connexion/déconnexion directe au clic (et menu clic droit pour oublier un réseau Wi-Fi ou dissocier un appareil Bluetooth), accès aux profils Wi-Fi enregistrés même si la localisation Windows est coupée, et ouverture directe des paramètres Windows pour les pages de confidentialité/localisation.

## Mettre à jour Smooth depuis `fursonek/smooth`

Si tu compiles en local :

```powershell
.\winrust\update-smooth.ps1
```

## Licence

GPL-3.0 — identique à [fursonek/smooth](https://github.com/fursonek/smooth).
