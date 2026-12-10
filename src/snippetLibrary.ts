import { getLang } from "./i18n";

/**
 * Built-in snippet library.
 * `{{name}}` marks a value asked for before running (letters, digits, spaces, `_` and `-` only,
 * so Go templates like `{{.Names}}` are left alone).
 * Flags: "!" = destructive (asks for confirmation), "mac" / "linux" = platform hint.
 */
export interface LibSnippet {
  id: string;
  /** Category id (Polish key, stable) - use `catLabel(catId)` to display it. */
  catId: string;
  /** Localized (getter, resolved at read time for the current language). */
  category: string;
  /** Localized (getter, resolved at read time for the current language). */
  name: string;
  command: string;
  danger?: boolean;
  os?: "mac" | "linux";
}

/** Row names are the Polish text; English equivalents live in EN_NAMES / EN_CATEGORIES / EN_PLACEHOLDERS below. */
type Row = [name: string, command: string, ...flags: ("!" | "mac" | "linux")[]];

const LIB: Record<string, { os?: "mac" | "linux"; rows: Row[] }> = {
  Git: {
    rows: [
      ["Status skrócony", "git status -sb"],
      ["Log jako graf", "git log --oneline --graph --decorate -20"],
      ["Commity autora", 'git log --author="{{autor}}" --oneline -20'],
      ["Diff przygotowanych zmian", "git diff --staged"],
      ["Dodaj wszystko i commit", 'git add -A && git commit -m "{{wiadomość}}"'],
      ["Popraw ostatni commit (bez zmiany opisu)", "git commit --amend --no-edit"],
      ["Nowa gałąź", "git switch -c {{gałąź}}"],
      ["Przełącz gałąź", "git switch {{gałąź}}"],
      ["Gałęzie wg daty", "git branch --sort=-committerdate --format='%(committerdate:relative)%09%(refname:short)'"],
      ["Pull z rebase", "git pull --rebase"],
      ["Push nowej gałęzi", "git push -u origin HEAD"],
      ["Fetch wszystkiego + prune", "git fetch --all --prune"],
      ["Stash z opisem", 'git stash push -m "{{opis}}"'],
      ["Lista stash", "git stash list"],
      ["Przywróć ostatni stash", "git stash pop"],
      ["Cofnij ostatni commit (zachowaj zmiany)", "git reset --soft HEAD~1"],
      ["Odrzuć zmiany w pliku", "git restore {{plik}}", "!"],
      ["Usuń scalone gałęzie lokalne", "git branch --merged | grep -vE '^\\*|main|master|develop' | xargs git branch -d", "!"],
      ["Kto zmienił linie pliku", "git blame -L {{od}},{{do}} {{plik}}"],
      ["Szukaj tekstu w historii", 'git log -S "{{tekst}}" --oneline'],
      ["Pliki z ostatniego commita", "git show --stat --oneline HEAD"],
      ["Ostatnie tagi", "git tag --sort=-creatordate | head -20"],
      ["Cherry-pick commita", "git cherry-pick {{commit}}"],
      ["Podgląd czyszczenia nieśledzonych", "git clean -nd"],
      ["Usuń nieśledzone pliki", "git clean -fd", "!"],
      ["Zdalne repozytoria", "git remote -v"],
      ["Rozmiar repozytorium", "git count-objects -vH"],
      ["Statystyki autorów", "git shortlog -sne --all | head -20"],
      ["Zmiany od wczoraj", 'git log --since="yesterday" --oneline'],
      ["Twardy reset do origin", "git fetch origin && git reset --hard origin/$(git branch --show-current)", "!"],
    ],
  },
  Docker: {
    rows: [
      ["Kontenery (tabela)", "docker ps --format 'table {{.Names}}\\t{{.Status}}\\t{{.Ports}}'"],
      ["Wszystkie kontenery", "docker ps -a"],
      ["Logi na żywo", "docker logs -f --tail 100 {{kontener}}"],
      ["Wejdź do kontenera (sh)", "docker exec -it {{kontener}} sh"],
      ["Wejdź do kontenera (bash)", "docker exec -it {{kontener}} bash"],
      ["Restart kontenera", "docker restart {{kontener}}"],
      ["Zużycie zasobów", "docker stats --no-stream"],
      ["Obrazy", "docker images"],
      ["Pobierz obraz", "docker pull {{obraz}}"],
      ["Uruchom tymczasowy kontener", "docker run --rm -it {{obraz}} sh"],
      ["Adres IP kontenera", "docker inspect {{kontener}} | grep -i '\"IPAddress\"'"],
      ["Stan healthcheck", "docker inspect --format '{{json .State.Health}}' {{kontener}}"],
      ["Procesy w kontenerze", "docker top {{kontener}}"],
      ["Kopiuj plik z kontenera", "docker cp {{kontener}}:{{ścieżka}} ."],
      ["Zbuduj obraz", "docker build -t {{tag}} ."],
      ["Historia warstw obrazu", "docker history {{obraz}}"],
      ["Sieci", "docker network ls"],
      ["Wolumeny", "docker volume ls"],
      ["Zajętość dysku", "docker system df"],
      ["Sprzątanie nieużywanych zasobów", "docker system prune -f", "!"],
      ["Usuń nieużywane obrazy", "docker image prune -a -f", "!"],
      ["Zatrzymaj wszystkie kontenery", "docker stop $(docker ps -q)", "!"],
      ["Kontekst Dockera", "docker context ls"],
    ],
  },
  "Docker Compose": {
    rows: [
      ["Uruchom w tle", "docker compose up -d"],
      ["Uruchom z przebudową", "docker compose up -d --build"],
      ["Zatrzymaj", "docker compose down"],
      ["Status usług", "docker compose ps"],
      ["Logi usługi", "docker compose logs -f --tail 100 {{usługa}}"],
      ["Aktualizuj obrazy i uruchom", "docker compose pull && docker compose up -d"],
      ["Restart usługi", "docker compose restart {{usługa}}"],
      ["Shell w usłudze", "docker compose exec {{usługa}} sh"],
      ["Sprawdź konfigurację", "docker compose config"],
      ["Zatrzymaj i usuń wolumeny", "docker compose down -v", "!"],
    ],
  },
  Proxmox: {
    os: "linux",
    rows: [
      ["Wersja Proxmox VE", "pveversion"],
      ["Lista maszyn VM", "qm list"],
      ["Lista kontenerów LXC", "pct list"],
      ["Zasoby klastra", "pvesh get /cluster/resources --type vm --output-format text"],
      ["Status klastra", "pvecm status"],
      ["Status magazynów", "pvesm status"],
      ["Start VM", "qm start {{vmid}}"],
      ["Wyłącz VM (łagodnie)", "qm shutdown {{vmid}}"],
      ["Restart VM", "qm reboot {{vmid}}"],
      ["Zatrzymaj VM (twardo)", "qm stop {{vmid}}", "!"],
      ["Konfiguracja VM", "qm config {{vmid}}"],
      ["Odblokuj VM", "qm unlock {{vmid}}"],
      ["Snapshot VM", "qm snapshot {{vmid}} {{nazwa}}"],
      ["Lista snapshotów VM", "qm listsnapshot {{vmid}}"],
      ["Przywróć snapshot VM", "qm rollback {{vmid}} {{nazwa}}", "!"],
      ["Start LXC", "pct start {{ctid}}"],
      ["Wyłącz LXC", "pct shutdown {{ctid}}"],
      ["Wejdź do LXC", "pct enter {{ctid}}"],
      ["Konfiguracja LXC", "pct config {{ctid}}"],
      ["Backup VM/CT", "vzdump {{vmid}} --mode snapshot --compress zstd --storage {{storage}}"],
      ["Dostępne szablony LXC", "pveam update && pveam available --section system"],
      ["Ostatnie zadania węzła", "pvesh get /nodes/$(hostname)/tasks --limit 15 --output-format text"],
      ["Usługi Proxmox", "systemctl status pveproxy pvedaemon pvestatd --no-pager"],
      ["Status ZFS", "zpool status"],
      ["Pule ZFS i zajętość", "zfs list -o name,used,avail,refer,mountpoint"],
      ["Aktualizacja Proxmox", "apt update && apt dist-upgrade", "!"],
    ],
  },
  "Linux / systemd": {
    os: "linux",
    rows: [
      ["Status usługi", "systemctl status {{usługa}} --no-pager"],
      ["Restart usługi", "sudo systemctl restart {{usługa}}"],
      ["Logi usługi na żywo", "journalctl -u {{usługa}} -f -n 100"],
      ["Usługi z błędem", "systemctl --failed"],
      ["Błędy od uruchomienia", "journalctl -b -p err --no-pager | tail -50"],
      ["Wersja systemu i jądra", "cat /etc/os-release && uname -r"],
      ["Pamięć", "free -h"],
      ["Dyski i partycje", "lsblk -f"],
      ["Top CPU", "ps aux --sort=-%cpu | head -15"],
      ["Top RAM", "ps aux --sort=-%mem | head -15"],
      ["Otwarte porty", "sudo ss -tulpn"],
      ["Zalogowani użytkownicy", "w"],
      ["Ostatnie logowania", "last -n 20"],
      ["Dostępne aktualizacje", "apt list --upgradable"],
      ["Aktualizacja systemu (apt)", "sudo apt update && sudo apt upgrade -y", "!"],
      ["Zadania cron", "crontab -l"],
      ["Firewall (ufw)", "sudo ufw status verbose"],
      ["Temperatury", "sensors"],
      ["Obciążenie I/O", "iostat -xz 1 3"],
      ["Restart serwera", "sudo reboot", "!"],
    ],
  },
  macOS: {
    os: "mac",
    rows: [
      ["Wersja systemu", "sw_vers"],
      ["Informacje o sprzęcie", "system_profiler SPHardwareDataType"],
      ["Bateria", "pmset -g batt"],
      ["Czas działania", "uptime"],
      ["Top CPU", "ps aux -r | head -15"],
      ["Top RAM", "ps aux -m | head -15"],
      ["Statystyki pamięci", "vm_stat"],
      ["Wyczyść cache DNS", "sudo dscacheutil -flushcache && sudo killall -HUP mDNSResponder"],
      ["Pokaż ukryte pliki w Finderze", "defaults write com.apple.finder AppleShowAllFiles -bool true && killall Finder"],
      ["Ukryj ukryte pliki w Finderze", "defaults write com.apple.finder AppleShowAllFiles -bool false && killall Finder"],
      ["Nie usypiaj komputera", "caffeinate -d"],
      ["Otwórz katalog w Finderze", "open ."],
      ["Kopiuj bieżącą ścieżkę", "pwd | pbcopy"],
      ["Dostępne aktualizacje", "softwareupdate -l"],
      ["Zużycie energii CPU", "sudo powermetrics -n 1 -i 1000 --samplers cpu_power"],
      ["Usuń kwarantannę aplikacji", "xattr -dr com.apple.quarantine {{ścieżka aplikacji}}", "!"],
      ["Przebuduj indeks Spotlight", "sudo mdutil -E /", "!"],
      ["Aktywna sieć Wi‑Fi", "networksetup -getairportnetwork en0"],
      ["Prędkość internetu", "networkQuality"],
    ],
  },
  "Pliki i dyski": {
    rows: [
      ["Zajętość katalogów", "du -sh * | sort -h"],
      ["Wolne miejsce", "df -h"],
      ["Pliki większe niż 100 MB", "find . -type f -size +100M -exec ls -lh {} + 2>/dev/null"],
      ["Szukaj pliku po nazwie", 'find . -iname "*{{nazwa}}*" -not -path "*/node_modules/*"'],
      ["Szukaj tekstu w plikach", 'grep -rn --exclude-dir={node_modules,.git} "{{tekst}}" .'],
      ["Drzewo katalogów", "find . -maxdepth 2 -not -path '*/.*' | sort"],
      ["Zmienione w ostatniej godzinie", "find . -type f -mmin -60 -not -path '*/.git/*'"],
      ["Liczba linii kodu", 'find . -name "*.{{rozszerzenie}}" -not -path "*/node_modules/*" | xargs wc -l | tail -1'],
      ["Spakuj katalog (tar.gz)", "tar -czf {{archiwum}}.tar.gz {{katalog}}"],
      ["Rozpakuj tar.gz", "tar -xzf {{archiwum}}"],
      ["Spakuj do zip", "zip -r {{archiwum}}.zip {{katalog}}"],
      ["Suma SHA-256", "shasum -a 256 {{plik}}"],
      ["Synchronizuj katalogi (rsync)", "rsync -avh --progress {{źródło}}/ {{cel}}/"],
      ["Lista z uprawnieniami", "ls -la"],
      ["Śledź koniec pliku", "tail -f {{plik}}"],
      ["Usuń pliki .DS_Store", "find . -name .DS_Store -delete", "!"],
    ],
  },
  Sieć: {
    rows: [
      ["Publiczny adres IP", "curl -s https://ifconfig.me && echo"],
      ["Lokalny adres IP", "ipconfig getifaddr en0", "mac"],
      ["Lokalne adresy IP", "hostname -I", "linux"],
      ["Kto słucha na porcie", "lsof -nP -iTCP:{{port}} -sTCP:LISTEN"],
      ["Zabij proces na porcie", "kill $(lsof -t -iTCP:{{port}} -sTCP:LISTEN)", "!"],
      ["Ping", "ping -c 4 {{host}}"],
      ["Traceroute", "traceroute {{host}}"],
      ["DNS – adresy", "dig +short {{domena}}"],
      ["DNS – rekordy", "dig {{domena}} +noall +answer"],
      ["Nagłówki HTTP", "curl -sI {{url}}"],
      ["Czasy odpowiedzi HTTP", "curl -o /dev/null -s -w 'DNS %{time_namelookup}s | połączenie %{time_connect}s | TTFB %{time_starttransfer}s | razem %{time_total}s\\n' {{url}}"],
      ["Test portu TCP", "nc -zv {{host}} {{port}}"],
      ["Certyfikat SSL (daty)", "echo | openssl s_client -connect {{domena}}:443 -servername {{domena}} 2>/dev/null | openssl x509 -noout -subject -dates"],
      ["Urządzenia w sieci lokalnej (ARP)", "arp -a"],
      ["Aktywne połączenia", "netstat -an | grep ESTABLISHED | head -30"],
      ["Serwer HTTP z bieżącego katalogu", "python3 -m http.server {{port}}"],
      ["Pobierz plik", "curl -LO {{url}}"],
    ],
  },
  Procesy: {
    rows: [
      ["Szukaj procesu", "pgrep -fl {{nazwa}}"],
      ["Zabij proces po nazwie", "pkill -f {{nazwa}}", "!"],
      ["Zabij proces po PID", "kill {{pid}}", "!"],
      ["Procesy z rodzicami", "ps -axo pid,ppid,%cpu,%mem,command | head -30"],
      ["Monitor procesów", "top -o cpu", "mac"],
      ["Monitor procesów (htop)", "htop"],
      ["Otwarte pliki procesu", "lsof -p {{pid}} | wc -l"],
      ["Uruchom w tle (nohup)", "nohup {{komenda}} > {{plik logu}} 2>&1 &"],
      ["Zadania w tle", "jobs -l"],
      ["Zmierz czas komendy", "time {{komenda}}"],
    ],
  },
  SSH: {
    rows: [
      ["Wygeneruj klucz ed25519", 'ssh-keygen -t ed25519 -C "{{email}}"'],
      ["Skopiuj klucz na serwer", "ssh-copy-id {{user}}@{{host}}"],
      ["Pokaż klucz publiczny", "cat ~/.ssh/id_ed25519.pub"],
      ["Klucz publiczny do schowka", "pbcopy < ~/.ssh/id_ed25519.pub", "mac"],
      ["Dodaj klucz do agenta (Keychain)", "ssh-add --apple-use-keychain ~/.ssh/id_ed25519", "mac"],
      ["Klucze w agencie", "ssh-add -l"],
      ["Tunel portu lokalnego", "ssh -N -L {{port lokalny}}:localhost:{{port zdalny}} {{user}}@{{host}}"],
      ["Proxy SOCKS", "ssh -N -D 1080 {{user}}@{{host}}"],
      ["Wyślij plik (scp)", "scp {{plik}} {{user}}@{{host}}:{{ścieżka}}"],
      ["Pobierz plik (scp)", "scp {{user}}@{{host}}:{{ścieżka}} ."],
      ["Usuń host z known_hosts", "ssh-keygen -R {{host}}"],
      ["Test połączenia (verbose)", "ssh -v {{user}}@{{host}} exit"],
      ["Konfiguracja SSH", "cat ~/.ssh/config"],
    ],
  },
  "Node / npm": {
    rows: [
      ["Zainstaluj zależności", "npm install"],
      ["Czysta instalacja (CI)", "npm ci"],
      ["Tryb deweloperski", "npm run dev"],
      ["Build", "npm run build"],
      ["Testy", "npm test"],
      ["Skrypty projektu", "npm run"],
      ["Przestarzałe pakiety", "npm outdated"],
      ["Audyt bezpieczeństwa", "npm audit"],
      ["Zależności najwyższego poziomu", "npm ls --depth=0"],
      ["Pakiety globalne", "npm ls -g --depth=0"],
      ["Wersje Node i npm", "node -v && npm -v"],
      ["Przeinstaluj node_modules", "rm -rf node_modules package-lock.json && npm install", "!"],
      ["Dodaj pakiet", "npm install {{pakiet}}"],
      ["Dodaj pakiet deweloperski", "npm install -D {{pakiet}}"],
    ],
  },
  Python: {
    rows: [
      ["Utwórz venv", "python3 -m venv .venv"],
      ["Aktywuj venv", "source .venv/bin/activate"],
      ["Zainstaluj requirements", "pip install -r requirements.txt"],
      ["Zapisz requirements", "pip freeze > requirements.txt"],
      ["Przestarzałe pakiety", "pip list --outdated"],
      ["Testy (pytest)", "python3 -m pytest -q"],
      ["uv: synchronizuj", "uv sync"],
      ["uv: uruchom skrypt", "uv run {{skrypt}}"],
      ["Formatuj JSON ze schowka", "pbpaste | python3 -m json.tool", "mac"],
    ],
  },
  "Rust / Tauri": {
    rows: [
      ["cargo build", "cargo build"],
      ["cargo run", "cargo run"],
      ["cargo test", "cargo test"],
      ["Clippy (ostrzeżenia jako błędy)", "cargo clippy -- -D warnings"],
      ["Formatowanie", "cargo fmt"],
      ["Aktualizuj zależności", "cargo update"],
      ["Tauri dev", "npm run tauri dev"],
      ["Tauri build", "npm run tauri build"],
    ],
  },
  Homebrew: {
    os: "mac",
    rows: [
      ["Aktualizuj wszystko", "brew update && brew upgrade"],
      ["Przestarzałe pakiety", "brew outdated"],
      ["Sprzątanie", "brew cleanup"],
      ["Zainstaluj pakiet", "brew install {{pakiet}}"],
      ["Szukaj pakietu", "brew search {{fraza}}"],
      ["Usługi", "brew services list"],
      ["Restart usługi", "brew services restart {{usługa}}"],
      ["Diagnostyka", "brew doctor"],
    ],
  },
  "Bazy danych": {
    rows: [
      ["PostgreSQL – połącz", "psql -h {{host}} -U {{user}} -d {{baza}}"],
      ["PostgreSQL – dump", "pg_dump -h {{host}} -U {{user}} {{baza}} > {{baza}}.sql"],
      ["PostgreSQL w kontenerze", "docker exec -it {{kontener}} psql -U postgres"],
      ["PostgreSQL – rozmiary baz", 'psql -U {{user}} -c "SELECT datname, pg_size_pretty(pg_database_size(datname)) FROM pg_database ORDER BY 2 DESC;"'],
      ["Redis – ping", "redis-cli ping"],
      ["Redis – pamięć", "redis-cli info memory"],
      ["Redis – klucze wg wzorca", "redis-cli --scan --pattern '{{wzorzec}}' | head -50"],
      ["MySQL – połącz", "mysql -h {{host}} -u {{user}} -p"],
      ["MongoDB – połącz", 'mongosh "{{uri}}"'],
      ["SQLite – otwórz", "sqlite3 {{plik}}"],
    ],
  },
  Kubernetes: {
    rows: [
      ["Pody we wszystkich namespace", "kubectl get pods -A"],
      ["Węzły", "kubectl get nodes -o wide"],
      ["Logi poda", "kubectl logs -f {{pod}} -n {{namespace}}"],
      ["Opis poda", "kubectl describe pod {{pod}} -n {{namespace}}"],
      ["Shell w podzie", "kubectl exec -it {{pod}} -n {{namespace}} -- sh"],
      ["Konteksty", "kubectl config get-contexts"],
      ["Zmień kontekst", "kubectl config use-context {{kontekst}}"],
      ["Zużycie zasobów podów", "kubectl top pods -A"],
      ["Restart deploymentu", "kubectl rollout restart deployment/{{deployment}} -n {{namespace}}"],
      ["Przekieruj port usługi", "kubectl port-forward svc/{{usługa}} {{port}}:{{port}} -n {{namespace}}"],
      ["Zdarzenia (najnowsze)", "kubectl get events -A --sort-by=.lastTimestamp | tail -30"],
    ],
  },
  Narzędzia: {
    rows: [
      ["Losowe hasło", "openssl rand -base64 24"],
      ["UUID", "uuidgen"],
      ["Base64 – zakoduj", 'echo -n "{{tekst}}" | base64'],
      ["Base64 – odkoduj", 'echo "{{tekst}}" | base64 -d'],
      ["Unix timestamp teraz", "date +%s"],
      ["Timestamp na datę", "date -r {{timestamp}}", "mac"],
      ["Pogoda", "curl -s 'wttr.in/{{miasto}}?format=3'"],
      ["Kalendarz", "cal"],
      ["Ostatnie komendy", "fc -l -30"],
      ["Wyczyść ekran", "clear"],
    ],
  },
};

export const LIBRARY: LibSnippet[] = Object.entries(LIB).flatMap(([catId, { os, rows }]) =>
  rows.map(([name, command, ...flags], i) => ({
    id: `lib:${catId}:${i}`,
    catId,
    get category() { return catLabel(catId); },
    get name() { return getLang() === "en" ? EN_NAMES[name] ?? name : name; },
    command,
    danger: flags.includes("!") || undefined,
    os: (flags.find((f) => f === "mac" || f === "linux") as LibSnippet["os"]) ?? os,
  })),
);

export const CATEGORIES = Object.keys(LIB);

/** Placeholder names in order of first appearance. */
export function placeholders(command: string): string[] {
  const names: string[] = [];
  for (const m of command.matchAll(/\{\{([\p{L}\d _-]+)\}\}/gu)) {
    if (!names.includes(m[1])) names.push(m[1]);
  }
  return names;
}

export function fillPlaceholders(command: string, values: Record<string, string>): string {
  return command.replace(/\{\{([\p{L}\d _-]+)\}\}/gu, (_m, n: string) => values[n] ?? "");
}

const EN_CATEGORIES: Record<string, string> = {
  Sieć: "Network", Procesy: "Processes", "Pliki i dyski": "Files and disks", "Bazy danych": "Databases",
  Narzędzia: "Tools", Moje: "Mine",
};

/** Category label in the current language (unknown/custom categories are shown as typed). */
export const catLabel = (id: string) => (getLang() === "en" ? EN_CATEGORIES[id] ?? id : id);

const EN_PLACEHOLDERS: Record<string, string> = {
  autor: "author", "wiadomość": "message", "gałąź": "branch", opis: "description", plik: "file", od: "from", do: "to",
  tekst: "text", kontener: "container", obraz: "image", "ścieżka": "path", "usługa": "service", nazwa: "name",
  "ścieżka aplikacji": "app path", rozszerzenie: "extension", archiwum: "archive", katalog: "directory",
  "źródło": "source", cel: "destination", domena: "domain", komenda: "command", "plik logu": "log file",
  "port lokalny": "local port", "port zdalny": "remote port", pakiet: "package", skrypt: "script", fraza: "query",
  baza: "database", wzorzec: "pattern", "kontekst": "context", miasto: "city",
};

/** Field label for a `{{placeholder}}` in the current language (custom names are shown as typed). */
export const placeholderLabel = (name: string) => (getLang() === "en" ? EN_PLACEHOLDERS[name] ?? name : name);

const EN_NAMES: Record<string, string> = {
  // Git
  "Status skrócony": "Short status", "Log jako graf": "Log as graph", "Commity autora": "Commits by author",
  "Diff przygotowanych zmian": "Diff of staged changes", "Dodaj wszystko i commit": "Add all and commit",
  "Popraw ostatni commit (bez zmiany opisu)": "Amend last commit (keep message)", "Nowa gałąź": "New branch",
  "Przełącz gałąź": "Switch branch", "Gałęzie wg daty": "Branches by date", "Pull z rebase": "Pull with rebase",
  "Push nowej gałęzi": "Push new branch", "Fetch wszystkiego + prune": "Fetch all + prune", "Stash z opisem": "Stash with message",
  "Lista stash": "List stashes", "Przywróć ostatni stash": "Pop last stash",
  "Cofnij ostatni commit (zachowaj zmiany)": "Undo last commit (keep changes)", "Odrzuć zmiany w pliku": "Discard changes in file",
  "Usuń scalone gałęzie lokalne": "Delete merged local branches", "Kto zmienił linie pliku": "Blame file lines",
  "Szukaj tekstu w historii": "Search text in history", "Pliki z ostatniego commita": "Files from last commit",
  "Ostatnie tagi": "Recent tags", "Cherry-pick commita": "Cherry-pick commit", "Podgląd czyszczenia nieśledzonych": "Preview untracked cleanup",
  "Usuń nieśledzone pliki": "Delete untracked files", "Zdalne repozytoria": "Remote repositories", "Rozmiar repozytorium": "Repository size",
  "Statystyki autorów": "Author stats", "Zmiany od wczoraj": "Changes since yesterday", "Twardy reset do origin": "Hard reset to origin",
  // Docker
  "Kontenery (tabela)": "Containers (table)", "Wszystkie kontenery": "All containers", "Logi na żywo": "Live logs",
  "Wejdź do kontenera (sh)": "Enter container (sh)", "Wejdź do kontenera (bash)": "Enter container (bash)",
  "Restart kontenera": "Restart container", "Zużycie zasobów": "Resource usage", "Obrazy": "Images", "Pobierz obraz": "Pull image",
  "Uruchom tymczasowy kontener": "Run temporary container", "Adres IP kontenera": "Container IP address",
  "Stan healthcheck": "Healthcheck status", "Procesy w kontenerze": "Processes in container", "Kopiuj plik z kontenera": "Copy file from container",
  "Zbuduj obraz": "Build image", "Historia warstw obrazu": "Image layer history", "Sieci": "Networks", "Wolumeny": "Volumes",
  "Zajętość dysku": "Disk usage", "Sprzątanie nieużywanych zasobów": "Prune unused resources", "Usuń nieużywane obrazy": "Delete unused images",
  "Zatrzymaj wszystkie kontenery": "Stop all containers", "Kontekst Dockera": "Docker contexts",
  // Docker Compose
  "Uruchom w tle": "Start in background", "Uruchom z przebudową": "Start with rebuild", "Zatrzymaj": "Stop", "Status usług": "Service status",
  "Logi usługi": "Service logs", "Aktualizuj obrazy i uruchom": "Update images and start", "Restart usługi": "Restart service",
  "Shell w usłudze": "Shell in service", "Sprawdź konfigurację": "Check configuration", "Zatrzymaj i usuń wolumeny": "Stop and remove volumes",
  // Proxmox
  "Wersja Proxmox VE": "Proxmox VE version", "Lista maszyn VM": "List VMs", "Lista kontenerów LXC": "List LXC containers",
  "Zasoby klastra": "Cluster resources", "Status klastra": "Cluster status", "Status magazynów": "Storage status", "Start VM": "Start VM",
  "Wyłącz VM (łagodnie)": "Shut down VM (graceful)", "Restart VM": "Reboot VM", "Zatrzymaj VM (twardo)": "Stop VM (forced)",
  "Konfiguracja VM": "VM configuration", "Odblokuj VM": "Unlock VM", "Snapshot VM": "VM snapshot", "Lista snapshotów VM": "List VM snapshots",
  "Przywróć snapshot VM": "Roll back VM snapshot", "Start LXC": "Start LXC", "Wyłącz LXC": "Shut down LXC", "Wejdź do LXC": "Enter LXC",
  "Konfiguracja LXC": "LXC configuration", "Backup VM/CT": "Back up VM/CT", "Dostępne szablony LXC": "Available LXC templates",
  "Ostatnie zadania węzła": "Recent node tasks", "Usługi Proxmox": "Proxmox services", "Status ZFS": "ZFS status",
  "Pule ZFS i zajętość": "ZFS pools and usage", "Aktualizacja Proxmox": "Update Proxmox",
  // Linux / systemd
  "Status usługi": "Service status", "Logi usługi na żywo": "Live service logs", "Usługi z błędem": "Failed services",
  "Błędy od uruchomienia": "Errors since boot", "Wersja systemu i jądra": "OS and kernel version", "Pamięć": "Memory",
  "Dyski i partycje": "Disks and partitions", "Top CPU": "Top CPU", "Top RAM": "Top RAM", "Otwarte porty": "Open ports",
  "Zalogowani użytkownicy": "Logged-in users", "Ostatnie logowania": "Recent logins", "Dostępne aktualizacje": "Available updates",
  "Aktualizacja systemu (apt)": "System update (apt)", "Zadania cron": "Cron jobs", "Firewall (ufw)": "Firewall (ufw)",
  "Temperatury": "Temperatures", "Obciążenie I/O": "I/O load", "Restart serwera": "Reboot server",
  // macOS
  "Wersja systemu": "OS version", "Informacje o sprzęcie": "Hardware info", "Bateria": "Battery", "Czas działania": "Uptime",
  "Statystyki pamięci": "Memory stats", "Wyczyść cache DNS": "Flush DNS cache", "Pokaż ukryte pliki w Finderze": "Show hidden files in Finder",
  "Ukryj ukryte pliki w Finderze": "Hide hidden files in Finder", "Nie usypiaj komputera": "Keep Mac awake",
  "Otwórz katalog w Finderze": "Open folder in Finder", "Kopiuj bieżącą ścieżkę": "Copy current path",
  "Zużycie energii CPU": "CPU power usage", "Usuń kwarantannę aplikacji": "Remove app quarantine",
  "Przebuduj indeks Spotlight": "Rebuild Spotlight index", "Aktywna sieć Wi‑Fi": "Current Wi-Fi network", "Prędkość internetu": "Internet speed",
  // Files and disks
  "Zajętość katalogów": "Directory sizes", "Wolne miejsce": "Free space", "Pliki większe niż 100 MB": "Files larger than 100 MB",
  "Szukaj pliku po nazwie": "Find file by name", "Szukaj tekstu w plikach": "Search text in files", "Drzewo katalogów": "Directory tree",
  "Zmienione w ostatniej godzinie": "Changed in the last hour", "Liczba linii kodu": "Lines of code",
  "Spakuj katalog (tar.gz)": "Archive directory (tar.gz)", "Rozpakuj tar.gz": "Extract tar.gz", "Spakuj do zip": "Zip directory",
  "Suma SHA-256": "SHA-256 checksum", "Synchronizuj katalogi (rsync)": "Sync directories (rsync)", "Lista z uprawnieniami": "List with permissions",
  "Śledź koniec pliku": "Follow file tail", "Usuń pliki .DS_Store": "Delete .DS_Store files",
  // Network
  "Publiczny adres IP": "Public IP address", "Lokalny adres IP": "Local IP address", "Lokalne adresy IP": "Local IP addresses",
  "Kto słucha na porcie": "Who listens on port", "Zabij proces na porcie": "Kill process on port", "Ping": "Ping", "Traceroute": "Traceroute",
  "DNS – adresy": "DNS - addresses", "DNS – rekordy": "DNS - records", "Nagłówki HTTP": "HTTP headers", "Czasy odpowiedzi HTTP": "HTTP response times",
  "Test portu TCP": "TCP port test", "Certyfikat SSL (daty)": "SSL certificate (dates)", "Urządzenia w sieci lokalnej (ARP)": "Local network devices (ARP)",
  "Aktywne połączenia": "Active connections", "Serwer HTTP z bieżącego katalogu": "HTTP server from current directory", "Pobierz plik": "Download file",
  // Processes
  "Szukaj procesu": "Find process", "Zabij proces po nazwie": "Kill process by name", "Zabij proces po PID": "Kill process by PID",
  "Procesy z rodzicami": "Processes with parents", "Monitor procesów": "Process monitor", "Monitor procesów (htop)": "Process monitor (htop)",
  "Otwarte pliki procesu": "Open files of process", "Uruchom w tle (nohup)": "Run in background (nohup)", "Zadania w tle": "Background jobs",
  "Zmierz czas komendy": "Time a command",
  // SSH
  "Wygeneruj klucz ed25519": "Generate ed25519 key", "Skopiuj klucz na serwer": "Copy key to server", "Pokaż klucz publiczny": "Show public key",
  "Klucz publiczny do schowka": "Public key to clipboard", "Dodaj klucz do agenta (Keychain)": "Add key to agent (Keychain)",
  "Klucze w agencie": "Keys in agent", "Tunel portu lokalnego": "Local port tunnel", "Proxy SOCKS": "SOCKS proxy",
  "Wyślij plik (scp)": "Upload file (scp)", "Pobierz plik (scp)": "Download file (scp)", "Usuń host z known_hosts": "Remove host from known_hosts",
  "Test połączenia (verbose)": "Connection test (verbose)", "Konfiguracja SSH": "SSH config",
  // Node / npm
  "Zainstaluj zależności": "Install dependencies", "Czysta instalacja (CI)": "Clean install (CI)", "Tryb deweloperski": "Dev mode", "Build": "Build",
  "Testy": "Tests", "Skrypty projektu": "Project scripts", "Przestarzałe pakiety": "Outdated packages", "Audyt bezpieczeństwa": "Security audit",
  "Zależności najwyższego poziomu": "Top-level dependencies", "Pakiety globalne": "Global packages", "Wersje Node i npm": "Node and npm versions",
  "Przeinstaluj node_modules": "Reinstall node_modules", "Dodaj pakiet": "Add package", "Dodaj pakiet deweloperski": "Add dev package",
  // Python
  "Utwórz venv": "Create venv", "Aktywuj venv": "Activate venv", "Zainstaluj requirements": "Install requirements", "Zapisz requirements": "Save requirements",
  "Testy (pytest)": "Tests (pytest)", "uv: synchronizuj": "uv: sync", "uv: uruchom skrypt": "uv: run script",
  "Formatuj JSON ze schowka": "Format JSON from clipboard",
  // Rust / Tauri
  "cargo build": "cargo build", "cargo run": "cargo run", "cargo test": "cargo test", "Clippy (ostrzeżenia jako błędy)": "Clippy (warnings as errors)",
  "Formatowanie": "Formatting", "Aktualizuj zależności": "Update dependencies", "Tauri dev": "Tauri dev", "Tauri build": "Tauri build",
  // Homebrew
  "Aktualizuj wszystko": "Update everything", "Sprzątanie": "Cleanup", "Zainstaluj pakiet": "Install package", "Szukaj pakietu": "Search package",
  "Usługi": "Services", "Diagnostyka": "Diagnostics",
  // Databases
  "PostgreSQL – połącz": "PostgreSQL - connect", "PostgreSQL – dump": "PostgreSQL - dump", "PostgreSQL w kontenerze": "PostgreSQL in container",
  "PostgreSQL – rozmiary baz": "PostgreSQL - database sizes", "Redis – ping": "Redis - ping", "Redis – pamięć": "Redis - memory",
  "Redis – klucze wg wzorca": "Redis - keys by pattern", "MySQL – połącz": "MySQL - connect", "MongoDB – połącz": "MongoDB - connect",
  "SQLite – otwórz": "SQLite - open",
  // Kubernetes
  "Pody we wszystkich namespace": "Pods in all namespaces", "Węzły": "Nodes", "Logi poda": "Pod logs", "Opis poda": "Describe pod",
  "Shell w podzie": "Shell in pod", "Konteksty": "Contexts", "Zmień kontekst": "Switch context", "Zużycie zasobów podów": "Pod resource usage",
  "Restart deploymentu": "Restart deployment", "Przekieruj port usługi": "Forward service port", "Zdarzenia (najnowsze)": "Recent events",
  // Tools
  "Losowe hasło": "Random password", "UUID": "UUID", "Base64 – zakoduj": "Base64 - encode", "Base64 – odkoduj": "Base64 - decode",
  "Unix timestamp teraz": "Current Unix timestamp", "Timestamp na datę": "Timestamp to date", "Pogoda": "Weather", "Kalendarz": "Calendar",
  "Ostatnie komendy": "Recent commands", "Wyczyść ekran": "Clear screen",
};
