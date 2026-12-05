import { useState } from "react";
import type { BindOpts, Outbound, Profile } from "../../lib/types";
import { useI18n } from "../../lib/i18n";

type ProtocolType = Outbound["type"]; // "socks" | "http" | "hysteria2"

/** TLS-протоколы, которые создаются только импортом: ручная форма не умеет
 *  их собирать целиком, но B4 даёт отредактировать TLS-параметры (SNI,
 *  отпечаток, insecure) и привязку к интерфейсу (B8). */
type TlsOutbound = Extract<
  Outbound,
  { type: "trojan" | "vless" | "vmess" | "tuic" }
>;

const TLS_LABEL: Record<TlsOutbound["type"], string> = {
  trojan: "Trojan",
  vless: "VLESS",
  vmess: "VMess",
  tuic: "TUIC",
};

/** uTLS-отпечатки, которые понимает sing-box/Xray. Пустая строка = дефолт
 *  (генератор подставит "chrome"). */
const FINGERPRINTS = [
  "chrome",
  "firefox",
  "safari",
  "ios",
  "android",
  "edge",
  "random",
  "randomized",
];

function isTlsOutbound(o: Outbound | undefined): o is TlsOutbound {
  return (
    !!o &&
    (o.type === "trojan" || o.type === "vless" || o.type === "vmess" || o.type === "tuic")
  );
}

interface Props {
  /** Если задан — режим редактирования, поля предзаполнены. */
  initial?: Profile;
  onSubmit: (name: string, outbound: Outbound) => void | Promise<void>;
  onCancel: () => void;
}

export function ProfileForm({ initial, onSubmit, onCancel }: Props) {
  const { t } = useI18n();
  // Форма умеет только socks/http/hysteria2 — остальные (xdrive и т.п.) отсекаем,
  // чтобы у `o` остались поля server/port.
  const raw = initial?.outbound;
  const tlsOutbound = isTlsOutbound(raw) ? raw : undefined;
  const o =
    raw && (raw.type === "socks" || raw.type === "http" || raw.type === "hysteria2")
      ? raw
      : undefined;
  const hasAuth = o?.type === "socks" || o?.type === "http";

  const [name, setName] = useState(initial?.name ?? "");
  const [type, setType] = useState<ProtocolType>(o?.type ?? "socks");
  const [server, setServer] = useState(o?.server ?? "");
  const [port, setPort] = useState(o ? String(o.port) : "1080");
  const [username, setUsername] = useState(hasAuth ? o!.username ?? "" : "");
  const [password, setPassword] = useState(
    o?.type === "hysteria2" ? o.password : hasAuth ? o!.password ?? "" : "",
  );
  const [tls, setTls] = useState(o?.type === "http" ? o.tls ?? false : false);
  const [sni, setSni] = useState(o?.type === "hysteria2" ? o.sni ?? "" : "");
  const [insecure, setInsecure] = useState(
    o?.type === "hysteria2" ? o.insecure ?? false : false,
  );
  const [obfsPassword, setObfsPassword] = useState(
    o?.type === "hysteria2" ? o.obfsPassword ?? "" : "",
  );
  const [up, setUp] = useState(
    o?.type === "hysteria2" && o.upMbps ? String(o.upMbps) : "",
  );
  const [down, setDown] = useState(
    o?.type === "hysteria2" && o.downMbps ? String(o.downMbps) : "",
  );

  // B4: TLS-параметры импортированного профиля (реальность/ws/grpc сохраняются
  // как есть — правим только sni/fingerprint/insecure).
  const [tlsSni, setTlsSni] = useState(tlsOutbound?.tls?.sni ?? "");
  const [tlsFingerprint, setTlsFingerprint] = useState(
    tlsOutbound?.tls?.fingerprint ?? "",
  );
  const [tlsInsecure, setTlsInsecure] = useState(tlsOutbound?.tls?.insecure ?? false);
  // B8: необязательная привязка источника (по умолчанию пусто = выключено).
  const [bindInterface, setBindInterface] = useState(
    tlsOutbound?.bind?.bindInterface ?? "",
  );
  const [bindAddress, setBindAddress] = useState(
    tlsOutbound?.bind?.inet4BindAddress ?? "",
  );
  const [error, setError] = useState<string | null>(null);

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!name.trim()) return setError(t("profiles.requireName"));

    if (tlsOutbound) {
      // Импортированный TLS-профиль: правим только TLS-секцию и bind,
      // остальные поля outbound'а (ключи, transport, Reality) не трогаем.
      const nextTls = {
        ...tlsOutbound.tls,
        sni: tlsSni.trim() || undefined,
        fingerprint: tlsFingerprint || undefined,
        insecure: tlsInsecure,
      };
      const iface = bindInterface.trim();
      const addr = bindAddress.trim();
      const bind: BindOpts | undefined =
        iface || addr
          ? {
              bindInterface: iface || undefined,
              inet4BindAddress: addr || undefined,
            }
          : undefined;
      await onSubmit(name.trim(), { ...tlsOutbound, tls: nextTls, bind });
      return;
    }

    const portNum = Number.parseInt(port, 10);
    if (!server.trim()) return setError(t("profiles.requireServer"));
    if (!Number.isFinite(portNum) || portNum < 1 || portNum > 65535)
      return setError(t("profiles.invalidPort"));

    const srv = server.trim();
    let outbound: Outbound;
    if (type === "socks") {
      outbound = {
        type: "socks",
        server: srv,
        port: portNum,
        username: username.trim() || undefined,
        password: password.trim() || undefined,
      };
    } else if (type === "http") {
      outbound = {
        type: "http",
        server: srv,
        port: portNum,
        username: username.trim() || undefined,
        password: password.trim() || undefined,
        tls,
      };
    } else {
      outbound = {
        type: "hysteria2",
        server: srv,
        port: portNum,
        password: password,
        sni: sni.trim() || undefined,
        insecure: insecure || undefined,
        obfsPassword: obfsPassword.trim() || undefined,
        upMbps: up.trim() ? Number.parseInt(up, 10) : undefined,
        downMbps: down.trim() ? Number.parseInt(down, 10) : undefined,
      };
    }

    await onSubmit(name.trim(), outbound);
  };

  return (
    <form className="profile-form" onSubmit={submit}>
      <label>
        {t("common.name")}
        <input value={name} onChange={(e) => setName(e.target.value)} placeholder={t("profiles.myProfile")} />
      </label>

      {tlsOutbound ? (
        <>
          <p className="hint">{t("profiles.tlsEditHint")}</p>

          <label>
            {t("common.protocol")}
            <input value={TLS_LABEL[tlsOutbound.type]} readOnly disabled />
          </label>
          <label>
            {t("common.server")}
            <input value={`${tlsOutbound.server}:${tlsOutbound.port}`} readOnly disabled />
          </label>

          <details className="advanced" open>
            <summary>{t("profiles.tlsSection")}</summary>

            <label>
              {t("profiles.sni")}
              <input
                value={tlsSni}
                onChange={(e) => setTlsSni(e.target.value)}
                placeholder={t("profiles.sniPlaceholder")}
              />
              <span className="field-hint">{t("profiles.sniHint")}</span>
            </label>
            {tlsOutbound.tls?.realityPublicKey && (
              <p className="warn">{t("profiles.realitySniHint")}</p>
            )}

            <label>
              {t("profiles.fingerprint")}
              <select
                value={tlsFingerprint}
                onChange={(e) => setTlsFingerprint(e.target.value)}
              >
                <option value="">{t("profiles.fingerprintDefault")}</option>
                {FINGERPRINTS.map((fp) => (
                  <option key={fp} value={fp}>
                    {fp}
                  </option>
                ))}
              </select>
              <span className="field-hint">{t("profiles.fingerprintHint")}</span>
            </label>

            <label className="checkbox">
              <input
                type="checkbox"
                checked={tlsInsecure}
                onChange={(e) => setTlsInsecure(e.target.checked)}
              />
              {t("profiles.insecure")}
            </label>
            <span className="field-hint">{t("profiles.insecureHint")}</span>
          </details>

          <details className="advanced">
            <summary>{t("profiles.bind")}</summary>
            <label>
              {t("profiles.bindInterface")}
              <input
                value={bindInterface}
                onChange={(e) => setBindInterface(e.target.value)}
                placeholder="Ethernet / en0"
              />
            </label>
            <label>
              {t("profiles.bindAddress")}
              <input
                value={bindAddress}
                onChange={(e) => setBindAddress(e.target.value)}
                placeholder="192.168.1.50"
              />
            </label>
            <span className="field-hint">{t("profiles.bindHint")}</span>
          </details>
        </>
      ) : (
        <>
          <label>
            {t("common.protocol")}
            <select value={type} onChange={(e) => setType(e.target.value as ProtocolType)}>
              <option value="socks">SOCKS5</option>
              <option value="http">HTTP(S)</option>
              {initial?.outbound.type === "hysteria2" && <option value="hysteria2">Hysteria 2</option>}
            </select>
          </label>

          <label>
            {t("common.server")}
            <input value={server} onChange={(e) => setServer(e.target.value)} placeholder="example.com" />
          </label>

          <label>
            {t("common.port")}
            <input
              type="number"
              value={port}
              onChange={(e) => setPort(e.target.value)}
              min={1}
              max={65535}
            />
          </label>

          {(type === "socks" || type === "http") && (
            <>
              <label>
                {t("profiles.usernameOptional")}
                <input value={username} onChange={(e) => setUsername(e.target.value)} />
              </label>
              <label>
                {t("profiles.passwordOptional")}
                <input
                  type="password"
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                />
              </label>
            </>
          )}

          {type === "http" && (
            <label className="checkbox">
              <input type="checkbox" checked={tls} onChange={(e) => setTls(e.target.checked)} />
              {t("profiles.httpTls")}
            </label>
          )}

          {type === "hysteria2" && (
            <>
              <label>
                {t("common.password")}
                <input
                  type="password"
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                />
              </label>

              <details className="advanced">
                <summary>
                  {t("profiles.advanced")}
                </summary>

                <label>
                  {t("profiles.sni")}
                  <input
                    value={sni}
                    onChange={(e) => setSni(e.target.value)}
                    placeholder={t("profiles.sniPlaceholder")}
                  />
                  <span className="field-hint">
                    {t("profiles.sniHint")}
                  </span>
                </label>

                <label>
                  {t("profiles.obfs")}
                  <input
                    value={obfsPassword}
                    onChange={(e) => setObfsPassword(e.target.value)}
                    placeholder={t("profiles.obfsPlaceholder")}
                  />
                  <span className="field-hint">
                    {t("profiles.obfsHint")}
                  </span>
                </label>

                <label>
                  {t("profiles.bandwidth")}
                  <div className="row-2">
                    <input
                      type="number"
                      value={up}
                      onChange={(e) => setUp(e.target.value)}
                      min={0}
                      placeholder={t("profiles.up")}
                    />
                    <input
                      type="number"
                      value={down}
                      onChange={(e) => setDown(e.target.value)}
                      min={0}
                      placeholder={t("profiles.down")}
                    />
                  </div>
                  <span className="field-hint">
                    {t("profiles.bandwidthHint")}
                  </span>
                </label>

                <label className="checkbox">
                  <input
                    type="checkbox"
                    checked={insecure}
                    onChange={(e) => setInsecure(e.target.checked)}
                  />
                  {t("profiles.insecure")}
                </label>
                <span className="field-hint">
                  {t("profiles.insecureHint")}
                </span>
              </details>
            </>
          )}
        </>
      )}

      {error && <p className="error">{error}</p>}

      <div className="profile-actions">
        <button type="submit">{initial ? t("common.save") : t("common.create")}</button>
        <button type="button" onClick={onCancel}>
          {t("common.cancel")}
        </button>
      </div>
    </form>
  );
}
