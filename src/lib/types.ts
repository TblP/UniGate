// Зеркало доменных моделей из src-tauri/src/models.rs.
// Держать синхронно с Rust-стороной (camelCase, теговые union'ы).

export interface TlsOpts {
  enabled: boolean;
  sni?: string;
  insecure?: boolean;
  alpn?: string[];
  fingerprint?: string;
  realityPublicKey?: string;
  realityShortId?: string;
  /** Мультиплексирование smux (opt-in; не поддерживается TUIC). */
  mux?: boolean;
}

/** Необязательная привязка исходящего соединения к интерфейсу/адресу. */
export interface BindOpts {
  /** Имя интерфейса ОС (sing-box `bind_interface`). */
  bindInterface?: string;
  /** Исходный IPv4-адрес (sing-box `inet4_bind_address`, Xray `sendThrough`). */
  inet4BindAddress?: string;
}

export type Transport =
  | { type: "ws"; path?: string; host?: string }
  | { type: "grpc"; serviceName?: string }
  | { type: "xhttp"; path?: string | null; host?: string | null; mode?: string | null; extra?: unknown };

export type Outbound =
  | {
      type: "socks";
      server: string;
      port: number;
      username?: string;
      password?: string;
    }
  | {
      type: "http";
      server: string;
      port: number;
      username?: string;
      password?: string;
      tls?: boolean;
    }
  | {
      type: "hysteria2";
      server: string;
      port: number;
      password: string;
      sni?: string;
      insecure?: boolean;
      obfsPassword?: string;
      upMbps?: number;
      downMbps?: number;
    }
  | {
      type: "shadowsocks";
      server: string;
      port: number;
      method: string;
      password: string;
    }
  | {
      type: "trojan";
      server: string;
      port: number;
      password: string;
      tls: TlsOpts;
      transport?: Transport;
      /** Привязка к интерфейсу/IP (opt-in). */
      bind?: BindOpts;
    }
  | {
      type: "vless";
      server: string;
      port: number;
      uuid: string;
      flow?: string;
      tls: TlsOpts;
      transport?: Transport;
      /** Привязка к интерфейсу/IP (opt-in). */
      bind?: BindOpts;
    }
  | {
      type: "vmess";
      server: string;
      port: number;
      uuid: string;
      alterId: number;
      security?: string;
      tls: TlsOpts;
      transport?: Transport;
      /** Привязка к интерфейсу/IP (opt-in). */
      bind?: BindOpts;
    }
  | {
      type: "naive";
      server: string;
      port: number;
      username: string;
      password: string;
      /** UDP over HTTP/3 (CONNECT-UDP). По умолчанию включено. */
      udpOverHttp3?: boolean;
    }
  | {
      type: "tuic";
      server: string;
      port: number;
      uuid: string;
      password: string;
      congestionControl?: string;
      tls: TlsOpts;
      /** Привязка к интерфейсу/IP (opt-in). */
      bind?: BindOpts;
    }
  | {
      // AmneziaWG — отдельный движок; config = готовый .conf
      type: "amnezia_wg";
      config: string;
      server: string;
      port: number;
    }
  | {
      // XDRIVE — транспорт Xray-core поверх облачного хранилища
      type: "xdrive";
      service: string;
      remoteFolder: string;
      secrets: string[];
      uuid: string;
      encryption: string;
      /** Привязка к интерфейсу/IP (opt-in; Xray использует sendThrough). */
      bind?: BindOpts;
    };

export interface Profile {
  id: string;
  name: string;
  outbound: Outbound;
  /** Id подписки, если профиль из неё. */
  subscriptionId?: string;
}

export interface Subscription {
  id: string;
  name: string;
  url: string;
  /** Число профилей из подписки. */
  count: number;
  skipped?: number;
  /** UNIX-время последнего обновления (сек). */
  updatedAt?: number;
}

export type ConnectionState =
  | { state: "disconnected" }
  | { state: "connecting" }
  | { state: "connected" }
  | { state: "disconnecting" }
  | { state: "error"; message: string };

export interface Traffic {
  /** Скорость отдачи, байт/с. */
  up: number;
  /** Скорость загрузки, байт/с. */
  down: number;
  /** Суммарно отдано за сессию, байт. */
  upTotal: number;
  /** Суммарно загружено за сессию, байт. */
  downTotal: number;
}

export type Theme = "system" | "light" | "dark";

export type Mode = "proxy" | "tun";

export type TunStack = "gvisor" | "system" | "mixed";

export type AppMode = "off" | "only" | "except";

export interface Routing {
  /** LAN (приватные IP) — напрямую. */
  bypassLan: boolean;
  /** Windows: сохранить конкретные маршруты и DNS одновременно активного OpenVPN/другого VPN. */
  vpnCompatibility: boolean;
  /** RU-трафик (geoip-ru + .ru/.рф/.su) — напрямую. */
  bypassRu: boolean;
  /** Весь трафик через туннель: без RU-обхода и per-app split (LAN остаётся нативной). */
  strict: boolean;
  /** Режим split по приложениям. */
  appMode: AppMode;
  /** Приложения через VPN (режим Only). */
  onlyApps: string[];
  /** Приложения напрямую (режим Except). */
  exceptApps: string[];
  /** B5: предпочтение «только зашифрованный DNS» (по умолчанию true). Информационный флаг. */
  encryptedDnsOnly: boolean;
}

export interface Settings {
  theme: Theme;
  language: string;
  autoConnect: boolean;
  activeProfileId: string | null;
  mode: Mode;
  /** Сетевой стек TUN (gvisor по умолчанию). */
  tunStack: TunStack;
  routing: Routing;
  /** Закрытие окна сворачивает в трей. */
  minimizeToTray: boolean;
  /** Windows: запуск с правами администратора без UAC (задача Планировщика). */
  adminLaunch: boolean;
}

export interface AndroidInstalledApp {
  packageName: string;
  name: string;
  icon: string;
}
