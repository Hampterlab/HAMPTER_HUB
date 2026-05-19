let projectionConfig = {};
let portsData = { outports: [], inports: [] };
let routingData = { matrix: {}, connection_count: 0 };
let connections = [];
let currentDevices = [];
let openDeviceDetails = new Set();
let virtualToolsData = {};
let portDebugData = { router_stats: {}, snapshot: { latest_outports: [], latest_inports: [], recent_events: [] } };
let mockPortData = { ok: false, running: false, source: 'mock/wave', config: {} };
let hubStatusData = null;
let betaReadinessData = null;
let provisioningData = { aps: [], hampter_aps: [], serial_ports: [] };
let mcpConnectionData = { cards: [] };
let selectedMcpCard = 'claude';
let vtBindingCounter = 0;
let activeTab = 'home';
let projectionDirty = false;
let realtimeSource = null;
let realtimeReconnectTimer = null;
let lastRevisions = null;

const inFlight = {
    home: false,
    tools: false,
    matrix: false,
    connections: false,
    virtual: false,
    portDebug: false,
    mock: false,
    beta: false,
    provisioning: false,
    mcp: false,
};

function escapeHtml(value) {
    const str = String(value ?? '');
    return str
        .replace(/&/g, '&amp;')
        .replace(/</g, '&lt;')
        .replace(/>/g, '&gt;')
        .replace(/"/g, '&quot;')
        .replace(/'/g, '&#039;');
}

function encArg(value) {
    return encodeURIComponent(String(value ?? ''));
}

function safeDomId(value) {
    return String(value ?? '').replace(/[^a-zA-Z0-9_-]/g, '_');
}

function byId(id) {
    return document.getElementById(id);
}

function setText(id, value) {
    const el = byId(id);
    if (el) el.textContent = value;
}

function setValue(id, value, overwrite = true) {
    const el = byId(id);
    if (el && (overwrite || !el.value)) el.value = value ?? '';
}

function setHtml(id, value) {
    const el = byId(id);
    if (el) el.innerHTML = value;
}

function statusTone(state) {
    const normalized = String(state || '').toLowerCase();
    if (['online', 'ready', 'running', 'ok', 'connected', 'configured'].includes(normalized)) return 'on';
    if (['detected', 'template', 'starting', 'provisioning', 'configurable', 'needs restart', 'needs-public-https'].includes(normalized)) return 'warn';
    return 'off';
}

function uniquePorts(ports) {
    const seen = new Set();
    return (ports || []).filter(port => {
        const key = port.port_id || `${port.device_id || ''}/${port.port_name || port.name || ''}`;
        if (seen.has(key)) return false;
        seen.add(key);
        return true;
    });
}

function deviceCapabilities(device) {
    const devicePorts = (portsData.devices || []).find(d => d.device_id === device.device_id) || {};
    const outports = uniquePorts([
        ...(devicePorts.outports || []),
        ...(portsData.outports || []).filter(p => p.device_id === device.device_id),
    ]);
    const inports = uniquePorts([
        ...(devicePorts.inports || []),
        ...(portsData.inports || []).filter(p => p.device_id === device.device_id),
    ]);
    return {
        tools: device.tools || [],
        outports,
        inports,
        assets: device.assets || [],
    };
}

function deviceCapabilityLabel(device) {
    const caps = deviceCapabilities(device);
    const pieces = [
        caps.tools.length ? `${caps.tools.length} tools` : '',
        caps.outports.length ? `${caps.outports.length} outports` : '',
        caps.inports.length ? `${caps.inports.length} inports` : '',
        caps.assets.length ? `${caps.assets.length} assets` : '',
    ].filter(Boolean);
    return pieces.join(' | ') || 'No capabilities announced yet';
}

function deviceGlyph() {
    return { cls: 'generic', text: 'DEV' };
}

function searchableDeviceText(device) {
    const caps = deviceCapabilities(device);
    const tools = caps.tools.map(t => `${t.name || ''} ${t.description || ''}`).join(' ');
    const ports = [
        ...caps.outports,
        ...caps.inports,
    ].map(p => `${p.name || p.port_name || ''} ${p.description || ''}`).join(' ');
    return `${device.device_id || ''} ${device.name || ''} ${device.alias || ''} ${tools} ${ports}`;
}

function deviceDisplayName(device) {
    const projection = projectionConfig.devices?.[device.device_id] || {};
    return projection.device_alias || device.alias || device.name || device.device_id;
}

function splitPortId(portId) {
    const idx = String(portId || '').indexOf('/');
    if (idx < 0) return { device_id: '', port_name: String(portId || '') };
    return {
        device_id: String(portId).slice(0, idx),
        port_name: String(portId).slice(idx + 1),
    };
}

function latestOutport(portId) {
    return (portDebugData.snapshot?.latest_outports || []).find(item => item.port_id === portId);
}

function latestInport(portId) {
    return (portDebugData.snapshot?.latest_inports || []).find(item => item.port_id === portId);
}

function formatLiveValue(value) {
    if (value === null || value === undefined || value === '') return '-';
    const n = Number(value);
    if (Number.isFinite(n)) return Math.abs(n) >= 10 ? n.toFixed(2) : n.toFixed(3);
    return String(value);
}

function deviceState(device) {
    return device.online_state || (device.online ? 'online' : (device.retained_only ? 'retained-only' : 'offline'));
}

async function fetchJson(url, options = undefined) {
    const res = await fetch(url, options);
    let data = {};
    try {
        data = await res.json();
    } catch (_e) {
        data = {};
    }
    if (!res.ok) {
        throw new Error(data.error || data.message || `${res.status} ${res.statusText}`);
    }
    return data;
}

function setDirty(enabled) {
    projectionDirty = enabled;
    const el = document.getElementById('dirty-indicator');
    el.style.display = enabled ? 'inline-flex' : 'none';
}

function addActivity(message, level = 'info') {
    const list = document.getElementById('activity-log');
    const li = document.createElement('li');
    li.className = `activity-${level}`;
    const time = new Date().toLocaleTimeString();
    li.textContent = `${time} - ${message}`;
    list.prepend(li);

    while (list.children.length > 8) {
        list.removeChild(list.lastChild);
    }
}

function showAlert(msg, type = 'success') {
    const el = document.getElementById('alert');
    el.textContent = msg;
    el.className = `alert alert-${type}`;
    el.style.display = 'block';
    addActivity(msg, type === 'error' ? 'error' : 'info');
    setTimeout(() => {
        el.style.display = 'none';
    }, 4000);
}

function switchTab(tabName) {
    document.querySelectorAll('.tab').forEach(t => t.classList.remove('active'));
    document.querySelectorAll('.tab-content').forEach(c => c.classList.remove('active'));

    document.querySelector(`.tab[onclick="switchTab('${tabName}')"]`).classList.add('active');
    document.getElementById(`tab-${tabName}`).classList.add('active');
    activeTab = tabName;

    if (tabName === 'home') loadHomeData();
    else if (tabName === 'devices') loadToolsData();
    else if (tabName === 'connect') loadProvisioningData();
    else if (tabName === 'signals') loadSignalsData();
    else if (tabName === 'mcp') loadMcpConnections().then(() => loadVirtualToolsData({ silent: true }));
    else if (tabName === 'settings') loadToolsData();
    else if (tabName === 'logs') loadPortDebugData();
}

function setBridgeStatus(online) {
    const el = byId('bridge-status');
    if (el) {
        el.className = `status-chip ${online ? 'online' : 'offline'}`;
        el.innerHTML = `<span class="led"></span>Bridge ${online ? 'online' : 'offline'}`;
    }
    const mcp = byId('top-mcp-indicator');
    if (mcp) {
        mcp.className = `status-chip ${online ? 'online' : 'offline'}`;
        mcp.innerHTML = `<span class="led"></span>MCP ${online ? 'ready' : 'offline'}`;
    }
}

function setHubReadyStatus(running) {
    const el = byId('hub-ready-status');
    if (el) {
        el.className = `status-chip ${running ? 'online' : 'offline'}`;
        el.innerHTML = `<span class="led"></span>Hub ${running ? 'ready' : 'degraded'}`;
    }
    const top = byId('top-hub-state');
    if (top) {
        top.className = `state-pill ${running ? 'on' : 'off'}`;
        top.textContent = running ? 'Running' : 'Needs attention';
    }
}

function setStreamStatus(connected) {
    const el = byId('stream-status');
    if (!el) return;
    el.className = `stream-chip ${connected ? 'online' : 'offline'}`;
    el.textContent = `Realtime: ${connected ? 'connected' : 'disconnected'}`;
}

function updateLiveStats(counts) {
    setText('live-devices', counts.devices_total ?? 0);
    setText('live-online', counts.devices_online ?? 0);
    setText('live-connections', counts.connections ?? 0);
    setText('live-vtools', counts.virtual_tools ?? 0);
    setText('home-devices', counts.devices_total ?? 0);
    setText('home-online', counts.devices_online ?? 0);
}

function refreshByRevisions(revisions) {
    if (!lastRevisions) {
        lastRevisions = revisions;
        return;
    }

    if (revisions.devices !== lastRevisions.devices) {
        if (activeTab === 'devices' || activeTab === 'settings' || activeTab === 'mcp') {
            if (activeTab === 'devices' || activeTab === 'settings') loadToolsData({ silent: true });
            if (activeTab === 'mcp') loadVirtualToolsData({ silent: true });
        }
    }

    if (revisions.connections !== lastRevisions.connections) {
        if (activeTab === 'signals') loadConnectionsData({ silent: true });
    }

    if (revisions.routing !== lastRevisions.routing) {
        if (activeTab === 'signals') loadMatrixData({ silent: true });
    }

    if (revisions.mock_ports !== lastRevisions.mock_ports) {
        if (activeTab === 'signals') loadMockPortsData({ silent: true });
    }

    if (revisions.virtual_tools !== lastRevisions.virtual_tools) {
        if (activeTab === 'mcp') loadVirtualToolsData({ silent: true });
    }

    if (revisions.status !== lastRevisions.status) {
        if (activeTab === 'home') loadHomeData({ silent: true });
        if (activeTab === 'devices') loadToolsData({ silent: true });
    }

    lastRevisions = revisions;
}

function connectRealtime() {
    if (realtimeSource) realtimeSource.close();

    realtimeSource = new EventSource('/api/stream');

    realtimeSource.addEventListener('snapshot', (ev) => {
        try {
            const snap = JSON.parse(ev.data);
            setBridgeStatus(!!snap.bridge_healthy);
            setHubReadyStatus(!!snap.hub_ready);
            updateLiveStats(snap.counts || {});
            renderHubSnapshot(snap.hub_status || null);
            setStreamStatus(true);
            refreshByRevisions(snap.revisions || {});
            if (activeTab === 'logs') loadPortDebugData({ silent: true });
        } catch (e) {
            console.error('snapshot parse error', e);
        }
    });

    realtimeSource.addEventListener('ping', () => {
        setStreamStatus(true);
        if (activeTab === 'logs') loadPortDebugData({ silent: true });
    });

    realtimeSource.onerror = () => {
        setStreamStatus(false);
        if (realtimeSource) {
            realtimeSource.close();
            realtimeSource = null;
        }
        if (!realtimeReconnectTimer) {
            realtimeReconnectTimer = setTimeout(() => {
                realtimeReconnectTimer = null;
                connectRealtime();
            }, 2000);
        }
    };
}

function renderHubSnapshot(status) {
    if (!status) return;
    hubStatusData = status;
    const mqtt = status.mqtt || {};
    const services = status.services || {};
    const mqttHost = mqtt.host_for_devices ? `${mqtt.host_for_devices}:${mqtt.port || 1884}` : 'No LAN IP detected';
    const hubReady = !!(services.mqtt?.healthy && services.bridge?.healthy && services.app?.healthy);
    setText('hub-mqtt-host', mqttHost);
    setText('hub-lan-ip', status.lan_ipv4 || 'Not detected');
    setText('hub-mode', status.mode || 'local-supervised');
    setText('top-lan-ip', mqtt.host_for_devices ? `${mqtt.host_for_devices}:${mqtt.port || 1884}` : 'No LAN IP');
    setText('settings-lan-ip', status.lan_ipv4 || 'Not detected');
    setText('prov-hub-target', mqtt.host_for_devices ? `${mqtt.host_for_devices}:${mqtt.port || 1884}` : 'No LAN IP');
    setValue('prov-mqtt-host', mqtt.host_for_devices || '', true);
    setValue('prov-mqtt-port', mqtt.port || '', true);
    setText('home-mqtt-status', services.mqtt?.healthy ? 'Ready' : 'Needs attention');
    setText('home-bridge-status', services.bridge?.healthy ? 'Ready' : 'Needs attention');
    setText('home-app-status', services.app?.healthy ? 'Ready' : 'Needs attention');

    const mqttEl = byId('top-mqtt-indicator');
    if (mqttEl) {
        mqttEl.className = `status-chip ${services.mqtt?.healthy ? 'online' : 'offline'}`;
        mqttEl.innerHTML = `<span class="led"></span>MQTT ${services.mqtt?.healthy ? 'reachable' : 'down'}`;
    }
    const mcpEl = byId('top-mcp-indicator');
    if (mcpEl) {
        mcpEl.className = `status-chip ${services.bridge?.healthy ? 'online' : 'offline'}`;
        mcpEl.innerHTML = `<span class="led"></span>MCP ${services.bridge?.healthy ? 'ready' : 'down'}`;
    }
    const topState = byId('top-hub-state');
    if (topState) {
        topState.className = `state-pill ${hubReady ? 'on' : 'off'}`;
        topState.textContent = hubReady ? 'Running' : 'Needs attention';
    }
    const copy = byId('home-hub-copy');
    if (copy) {
        copy.textContent = hubReady
            ? 'Hub services are running.'
            : 'A local service needs attention.';
    }
}

async function loadHomeData(options = {}) {
    if (inFlight.home) return;
    inFlight.home = true;
    try {
        const [status, beta, devices, ports, conns, debug] = await Promise.all([
            fetchJson('/api/hub/status'),
            fetchJson('/api/private-beta/readiness'),
            fetchJson('/api/devices'),
            fetchJson('/api/ports'),
            fetchJson('/api/routing/connections'),
            fetchJson('/api/port-debug?limit=30'),
        ]);
        currentDevices = devices;
        portsData = ports;
        connections = conns;
        portDebugData = debug;
        renderHubSnapshot(status);
        renderBetaReadiness(beta);
        renderHomeOverview();
        renderHomeDeviceCards();
        renderHomeCompositions();
        if (!options.silent) addActivity('Hub status refreshed');
    } catch (e) {
        showAlert('Failed to load Hub status: ' + e.message, 'error');
    } finally {
        inFlight.home = false;
    }
}

function renderHomeOverview() {
    const devices = currentDevices || [];
    const online = devices.filter(d => deviceState(d) === 'online').length;
    const offline = devices.filter(d => ['offline', 'stale', 'retained-only'].includes(deviceState(d))).length;
    const needsSetup = devices.filter(d => ['provisioning', 'provisioning-needed', 'needs-attention'].includes(deviceState(d))).length;
    setText('home-devices', devices.length);
    setText('home-online', online);
    setText('home-needs-setup', needsSetup);
    setText('home-offline', offline);
}

function renderHomeDeviceCards() {
    const container = byId('home-device-cards');
    if (!container) return;
    const devices = (currentDevices || []).slice().sort((a, b) => {
        const aOnline = deviceState(a) === 'online' ? 0 : 1;
        const bOnline = deviceState(b) === 'online' ? 0 : 1;
        return aOnline - bOnline || String(deviceDisplayName(a)).localeCompare(String(deviceDisplayName(b)));
    });
    if (devices.length === 0) {
        container.innerHTML = '<p>No devices yet. Connect a HAMPTER device to begin.</p>';
        return;
    }
    container.innerHTML = devices.slice(0, 6).map(device => {
        const glyph = deviceGlyph(device);
        const capabilities = deviceCapabilityLabel(device);
        const state = deviceState(device);
        const ip = device.http_base || device.ip || device.last_status?.ip || '-';
        return `
            <button class="friendly-device ${state !== 'online' ? 'muted' : ''}" onclick="switchTab('devices')">
                <span class="device-glyph ${glyph.cls}">${glyph.text}</span>
                <span>
                    <strong>${escapeHtml(deviceDisplayName(device))}</strong>
                    <small>${escapeHtml(capabilities)} | ${escapeHtml(state)}</small>
                    <small>${escapeHtml(ip)}</small>
                </span>
            </button>
        `;
    }).join('');
}

function renderHomeCompositions() {
    const container = byId('home-compositions');
    if (!container) return;
    const active = (connections || []).filter(conn => conn.enabled !== false);
    if (active.length === 0) {
        container.innerHTML = '<p>No active compositions. Open Signals to connect a source to a device variable.</p>';
        return;
    }
    container.innerHTML = active.slice(0, 5).map(conn => {
        const delivery = conn.last_delivery_status || 'waiting';
        const lastValue = formatLiveValue(conn.last_routed_value);
        return `
            <div class="composition-row">
                <span class="port-badge out">${escapeHtml(conn.source)}</span>
                <span class="arrow">-&gt;</span>
                <span class="port-badge in">${escapeHtml(conn.target)}</span>
                <span class="state-pill ${delivery === 'delivered' || delivery === 'published' ? 'on' : 'warn'}">${escapeHtml(delivery)}</span>
                <small>value ${escapeHtml(lastValue)}</small>
            </div>
        `;
    }).join('');
}

function renderBetaReadiness(data) {
    betaReadinessData = data;
    const grade = document.getElementById('beta-grade');
    const list = document.getElementById('beta-readiness-list');
    if (!grade || !list || !data) return;

    grade.textContent = data.grade || 'unknown';
    grade.className = `state-pill ${data.ok ? 'on' : 'off'}`;

    const checks = data.checks || [];
    if (checks.length === 0) {
        list.innerHTML = '<p>No readiness checks available.</p>';
        return;
    }

    list.innerHTML = checks.map(item => `
        <div class="readiness-row readiness-${escapeHtml(item.status)}">
            <span class="readiness-dot"></span>
            <div>
                <strong>${escapeHtml(item.label)}</strong>
                <small>${escapeHtml(item.details || '')}</small>
            </div>
            <span class="mono">${escapeHtml(item.status)}</span>
        </div>
    `).join('');
}

async function loadSignalsData(options = {}) {
    await Promise.all([
        loadConnectionsData({ silent: true }),
        loadMatrixData({ silent: true }),
        loadMockPortsData({ silent: true }),
        loadPortDebugData({ silent: true }),
        fetchJson('/api/devices').then(devices => { currentDevices = devices; }),
    ]);
    renderMockPort();
    renderSignalColumns();
    if (!options.silent) addActivity('Signals refreshed');
}

async function loadProvisioningData(options = {}) {
    if (inFlight.provisioning) return;
    inFlight.provisioning = true;
    try {
        provisioningData = await fetchJson('/api/provisioning/scan');
        renderProvisioningData();
        if (!options.silent) addActivity('Provisioning scan refreshed');
    } catch (e) {
        showAlert('Provisioning scan failed: ' + e.message, 'error');
    } finally {
        inFlight.provisioning = false;
    }
}

function renderProvisioningData() {
    const mqtt = provisioningData.mqtt || {};
    const hubTarget = byId('prov-hub-target');
    if (mqtt.host_for_devices) {
        setText('prov-hub-target', `${mqtt.host_for_devices}:${mqtt.port || 1884}`);
        setValue('prov-mqtt-host', mqtt.host_for_devices, true);
        setValue('prov-mqtt-port', mqtt.port || 1884, true);
        if (hubTarget) hubTarget.className = `state-pill ${mqtt.lan_reachable ? 'success' : 'warn'} mono`;
    } else {
        setText('prov-hub-target', 'No LAN IP');
        setValue('prov-mqtt-host', '', true);
        setValue('prov-mqtt-port', mqtt.port || 1884, true);
        if (hubTarget) hubTarget.className = 'state-pill warn mono';
    }
    renderWifiProfiles();

    const aps = provisioningData.hampter_aps || [];
    const apList = document.getElementById('provisioning-ap-list');
    if (apList) {
        if (aps.length === 0) {
            apList.innerHTML = '<p>No setup APs found. Connect to a hampter_* Wi-Fi network, then scan again.</p>';
        } else {
        apList.innerHTML = aps.map(ap => `
                <button class="select-row" onclick="selectProvisioningAp(decodeURIComponent('${encArg(ap.ssid)}'), decodeURIComponent('${encArg((ap.bssid || [])[0] || '')}'))">
                    <span class="mono">${escapeHtml(ap.ssid)}</span>
                    <small>${escapeHtml(ap.signal || (ap.bssid || []).join(', ') || 'BSSID hidden')}</small>
                </button>
            `).join('');
            if (aps.length === 1 && !byId('prov-device-ap')?.value) {
                const only = aps[0];
                setProvisioningApFields(only.ssid, (only.bssid || [])[0] || '');
            }
        }
    }

    const serial = provisioningData.serial_ports || [];
    const serialList = document.getElementById('provisioning-serial-list');
    if (serialList) {
        if (serial.length === 0) {
            serialList.innerHTML = '<p>No USB serial ports found. Network-only devices are expected to appear through MQTT.</p>';
        } else {
            serialList.innerHTML = serial.map(port => `
                <div class="debug-item">
                    <div class="debug-item-head"><span class="port-badge in">${escapeHtml(port.port)}</span></div>
                    <div class="debug-item-meta">${escapeHtml(port.name || port.description || '')}</div>
                    <div class="debug-item-sub">${escapeHtml(port.pnp_device_id || '')}</div>
                </div>
            `).join('');
        }
    }
}

function inferDeviceIdFromAp(ssid, bssid) {
    const direct = String(ssid || '').match(/([A-Fa-f0-9]{6})$/);
    if (direct) return `dev-${direct[1].toUpperCase()}`;
    const parts = String(bssid || '').split(':').map(p => parseInt(p, 16));
    if (parts.length === 6 && parts.every(n => Number.isInteger(n))) {
        parts[5] = (parts[5] + 255) & 255;
        return `dev-${[parts[3], parts[4], parts[5]].map(n => n.toString(16).padStart(2, '0')).join('').toUpperCase()}`;
    }
    return '';
}

function setProvisioningApFields(ssid, bssid = '') {
    setValue('prov-device-ap', ssid, true);
    setValue('prov-device-url', 'http://192.168.4.1', false);
    const inferred = inferDeviceIdFromAp(ssid, bssid);
    if (inferred) setValue('prov-device-id', inferred, false);
}

function selectProvisioningAp(ssid, bssid = '') {
    setProvisioningApFields(ssid, bssid);
    showAlert(`Selected ${ssid}`, 'success');
}

function renderWifiProfiles() {
    const select = byId('prov-wifi-profile');
    if (!select) return;
    const profiles = (provisioningData.wifi_profiles || []).filter(profile => !profile.is_hampter);
    if (profiles.length === 0) {
        select.innerHTML = '<option value="">Manual Wi-Fi</option>';
        setValue('prov-wifi-ssid', '', true);
        return;
    }

    const saved = localStorage.getItem('hampter.home_wifi_ssid') || '';
    const recommended = profiles.find(profile => profile.ssid === saved)
        || profiles.find(profile => profile.recommended)
        || profiles.find(profile => profile.ssid?.toLowerCase() === 'hamsterwifi')
        || profiles[0];

    select.innerHTML = profiles.map(profile => `
        <option value="${escapeHtml(profile.ssid)}" ${profile.ssid === recommended.ssid ? 'selected' : ''}>
            ${escapeHtml(profile.ssid)}${profile.recommended ? ' (saved)' : ''}
        </option>
    `).join('');
    selectWifiProfile(recommended.ssid, false);
}

function selectWifiProfile(ssid, remember = true) {
    setValue('prov-wifi-ssid', ssid, true);
    setValue('prov-manual-wifi-ssid', '', true);
    const useSaved = byId('prov-use-saved-password');
    if (useSaved) useSaved.checked = !!ssid;
    if (remember && ssid) localStorage.setItem('hampter.home_wifi_ssid', ssid);
}

function collectProvisioningPayload() {
    const manualSsid = byId('prov-manual-wifi-ssid')?.value?.trim() || '';
    const profileSsid = byId('prov-wifi-profile')?.value?.trim() || byId('prov-wifi-ssid')?.value?.trim() || '';
    const manualPassword = byId('prov-wifi-password')?.value || '';
    const wifiSsid = manualSsid || profileSsid;
    const useSaved = !manualSsid && !manualPassword && !!profileSsid && byId('prov-use-saved-password')?.checked !== false;
    return {
        device_ap: byId('prov-device-ap')?.value || '',
        device_url: byId('prov-device-url')?.value || 'http://192.168.4.1',
        device_id: byId('prov-device-id')?.value || '',
        wifi_ssid: wifiSsid,
        wifi_profile_ssid: profileSsid,
        wifi_password: manualPassword,
        use_saved_wifi_password: useSaved,
        mqtt_host: byId('prov-mqtt-host')?.value || '',
        mqtt_port: Number(byId('prov-mqtt-port')?.value || 0) || undefined,
    };
}

async function buildProvisioningPlan() {
    try {
        const payload = collectProvisioningPayload();
        const result = await fetchJson('/api/provisioning/plan', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify(payload)
        });
        const redacted = JSON.parse(JSON.stringify(result));
        if (redacted.payload?.wifi_password) redacted.payload.wifi_password = '********';
        if (payload.use_saved_wifi_password && redacted.payload) redacted.payload.wifi_password = '<saved in Windows>';
        document.getElementById('provisioning-plan').textContent = JSON.stringify(redacted, null, 2);
        showAlert('Provisioning payload prepared with LAN MQTT host', 'success');
    } catch (e) {
        showAlert('Provisioning plan failed: ' + e.message, 'error');
    }
}

async function applyProvisioning() {
    const payload = collectProvisioningPayload();
    if (!payload.wifi_ssid.trim()) {
        showAlert('Choose a saved Wi-Fi profile or enter one manually', 'error');
        return;
    }
    if (!payload.wifi_password && !payload.use_saved_wifi_password) {
        showAlert('Wi-Fi password is required for manual setup', 'error');
        return;
    }

    const box = byId('provisioning-plan');
    try {
        if (box) box.textContent = 'Sending settings to device portal...';
        const result = await fetchJson('/api/provisioning/apply', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify(payload),
        });
        setValue('prov-device-id', result.device_id || payload.device_id, false);
        if (box) {
            box.textContent = [
                `Sent to ${result.device_url}`,
                `Device ${result.device_id || '(auto)'}`,
                `Wi-Fi ${payload.wifi_ssid}`,
                `MQTT ${result.mqtt_host}:${result.mqtt_port}`,
                'Waiting for MQTT announce...',
            ].join('\n');
        }
        showAlert('Provisioning sent. Waiting for device announce...', 'success');
        await waitForProvisionedDevice(result.device_id);
    } catch (e) {
        if (box) box.textContent = `Provisioning failed:\n${e.message}`;
        showAlert('Provisioning failed: ' + e.message, 'error');
    }
}

function sleep(ms) {
    return new Promise(resolve => setTimeout(resolve, ms));
}

async function waitForProvisionedDevice(deviceId) {
    if (!deviceId) return;
    const box = byId('provisioning-plan');
    for (let i = 0; i < 25; i++) {
        await sleep(2000);
        const devices = await fetchJson('/api/devices');
        currentDevices = devices;
        const device = devices.find(d => d.device_id === deviceId);
        if (device && deviceState(device) === 'online') {
            if (box) box.textContent = `Connected.\n${deviceDisplayName(device)} is online as ${deviceId}.`;
            showAlert(`${deviceId} connected`, 'success');
            renderHomeOverview();
            return;
        }
        if (box) box.textContent = `Waiting for ${deviceId}...\n${i + 1}/25`;
    }
    if (box) box.textContent = `Settings were sent, but ${deviceId} has not announced yet.`;
    showAlert('Settings sent, device has not announced yet', 'error');
}

async function loadMcpConnections(options = {}) {
    if (inFlight.mcp) return;
    inFlight.mcp = true;
    try {
        mcpConnectionData = await fetchJson('/api/mcp/connections');
        renderMcpConnections();
        if (!options.silent) addActivity('MCP connection templates refreshed');
    } catch (e) {
        showAlert('Failed to load MCP connections: ' + e.message, 'error');
    } finally {
        inFlight.mcp = false;
    }
}

function renderMcpConnections() {
    const container = document.getElementById('mcp-connection-cards');
    if (!container) return;
    const cards = mcpConnectionData.cards || [];
    if (cards.length === 0) {
        container.innerHTML = '<p>No MCP connection templates available.</p>';
        setHtml('mcp-connection-detail', '<p>No clients available.</p>');
        return;
    }
    if (!cards.some(card => card.id === selectedMcpCard)) selectedMcpCard = cards[0].id;
    container.innerHTML = cards.map(card => `
        <button class="mcp-rail-card ${card.id === selectedMcpCard ? 'active' : ''}" onclick="selectMcpCard('${escapeHtml(card.id)}')">
            <span class="service-icon">${escapeHtml((card.name || '?').slice(0, 2).toUpperCase())}</span>
            <span>
                <strong>${escapeHtml(card.name)}</strong>
                <small>${escapeHtml(card.status || 'not-detected')}</small>
                <small>${/chatgpt/i.test(card.name || card.id || '') ? 'Public HTTPS endpoint required' : escapeHtml(card.description || '')}</small>
            </span>
            <span class="state-pill ${statusTone(card.status)}">${escapeHtml(card.status || '-')}</span>
        </button>
    `).join('');
    renderMcpConnectionDetail();
}

function selectMcpCard(cardId) {
    selectedMcpCard = cardId;
    renderMcpConnections();
}

function renderMcpConnectionDetail() {
    const detail = byId('mcp-connection-detail');
    if (!detail) return;
    const cards = mcpConnectionData.cards || [];
    const card = cards.find(item => item.id === selectedMcpCard) || cards[0];
    if (!card) {
        detail.innerHTML = '<p>No client selected.</p>';
        return;
    }
    const isChatGpt = /chatgpt/i.test(card.name || card.id || '');
    const canInstall = !!card.can_install && ['claude', 'codex'].includes(card.id);
    const templates = card.templates || [];
    detail.innerHTML = `
        <div class="connection-detail-head">
            <div>
                <p class="eyebrow">Client</p>
                <h3>${escapeHtml(card.name)}</h3>
                <p>${escapeHtml(card.description || '')}</p>
            </div>
            <span class="state-pill ${statusTone(card.status)}">${escapeHtml(card.status || '-')}</span>
        </div>
        ${isChatGpt ? `
            <div class="notice-card">
                <strong>Public HTTPS required.</strong>
                <p>ChatGPT cannot use localhost. Expose the Hub MCP endpoint through a trusted HTTPS tunnel and validate /mcp.</p>
            </div>
            <div class="install-panel">
                <label>Public MCP URL
                    <input id="chatgpt-public-url" type="url" placeholder="https://your-public-host.example/mcp">
                </label>
                <button class="btn btn-primary" onclick="installMcpConnection('chatgpt')">Validate URL</button>
                <div id="mcp-install-result" class="install-result">No public endpoint saved by HAMPTER. ChatGPT setup happens in ChatGPT after validation.</div>
            </div>
        ` : ''}
        ${canInstall ? `
            <div class="install-panel">
                <div class="install-grid">
                    <span>Config</span><code>${escapeHtml(card.config_path || '-')}</code>
                    <span>Detected</span><strong>${card.detected ? 'yes' : 'no'}</strong>
                    <span>Installed</span><strong>${card.configured ? 'yes' : 'no'}</strong>
                    ${card.running !== undefined ? `<span>App running</span><strong>${card.running ? 'yes' : 'no'}</strong>` : ''}
                </div>
                <div class="actions-row">
                    <button class="btn btn-primary" onclick="installMcpConnection('${escapeHtml(card.id)}')">${escapeHtml(card.action_label || 'Install Config')}</button>
                    <button class="btn" onclick="testMcpConnection()">Test Hub MCP</button>
                </div>
                <div id="mcp-install-result" class="install-result">${card.id === 'claude' ? 'HAMPTER can close and reopen Claude so the config loads immediately.' : 'Config changes create a backup first. Restart the client after install.'}</div>
            </div>
        ` : ''}
        <div class="endpoint-grid">
            ${templates.map(item => `
                <div class="endpoint-row">
                    <label>${escapeHtml(item.label)}</label>
                    <code>${escapeHtml(item.value)}</code>
                </div>
            `).join('')}
        </div>
        <div class="actions-row">
            <button class="btn btn-primary" onclick="copySelectedMcpConfig()">Copy Config</button>
            <button class="btn" onclick="loadMcpConnections()">Refresh</button>
        </div>
    `;
}

async function copySelectedMcpConfig() {
    const card = (mcpConnectionData.cards || []).find(item => item.id === selectedMcpCard);
    if (!card) return;
    const text = (card.templates || []).map(item => `${item.label}: ${item.value}`).join('\n') || `${card.name}: ${card.status}`;
    try {
        await navigator.clipboard.writeText(text);
        showAlert(`${card.name} connection details copied`, 'success');
    } catch (_e) {
        showAlert('Clipboard is not available in this browser context', 'error');
    }
}

function renderMcpInstallResult(result, tone = 'success') {
    const el = byId('mcp-install-result');
    if (!el) return;
    const backup = result.backup_path ? ` Backup: ${result.backup_path}` : '';
    const restart = result.restart_required ? ' Restart required.' : '';
    el.className = `install-result ${tone === 'error' ? 'error' : 'success'}`;
    el.textContent = `${result.message || 'Done.'}${backup}${restart}`;
}

async function installMcpConnection(clientId) {
    try {
        const body = {};
        if (clientId === 'chatgpt') {
            body.public_url = byId('chatgpt-public-url')?.value || '';
        } else if (clientId === 'claude') {
            body.restart_client = true;
        }
        const result = await fetchJson(`/api/mcp/connections/${encArg(clientId)}/install`, {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify(body),
        });
        renderMcpInstallResult(result, result.validated === false ? 'error' : 'success');
        showAlert(result.message || `${clientId} MCP connection updated`, result.validated === false ? 'error' : 'success');
        if (clientId !== 'chatgpt') await loadMcpConnections({ silent: true });
    } catch (e) {
        renderMcpInstallResult({ message: e.message }, 'error');
        showAlert(`MCP setup failed: ${e.message}`, 'error');
    }
}

async function testMcpConnection() {
    try {
        const result = await fetchJson('/api/mcp/connections/test', { method: 'POST' });
        renderMcpInstallResult({
            message: result.ok ? `Hub MCP reachable at ${result.local_mcp}` : 'Hub MCP is not reachable.',
        }, result.ok ? 'success' : 'error');
        showAlert(result.ok ? 'Hub MCP is reachable' : 'Hub MCP test failed', result.ok ? 'success' : 'error');
    } catch (e) {
        renderMcpInstallResult({ message: e.message }, 'error');
        showAlert(`MCP test failed: ${e.message}`, 'error');
    }
}

async function loadToolsData(options = {}) {
    if (inFlight.tools) return;
    inFlight.tools = true;
    try {
        const [projection, devices, ports, debug] = await Promise.all([
            fetchJson('/api/projection/config'),
            fetchJson('/api/devices'),
            fetchJson('/api/ports'),
            fetchJson('/api/port-debug?limit=30'),
        ]);
        projectionConfig = projection;
        currentDevices = devices;
        portsData = ports;
        portDebugData = debug;
        renderDevices();
        renderGlobalSettings();
        if (!options.silent) addActivity('Tool projection data refreshed');
    } catch (e) {
        showAlert('Failed to load tools data: ' + e.message, 'error');
    } finally {
        inFlight.tools = false;
    }
}

function renderDevices() {
    const container = document.getElementById('devices-container');
    const showOffline = document.getElementById('show-offline-devices')?.checked;
    const query = (document.getElementById('device-search')?.value || '').toLowerCase().trim();
    captureOpenDeviceDetails();

    if (!currentDevices || currentDevices.length === 0) {
        container.innerHTML = '<p>No registered devices.</p>';
        return;
    }

    let filtered = currentDevices.filter(d => d.online || d.visible || d.stale || d.retained_only || showOffline);
    if (query) {
        filtered = filtered.filter(d => {
            return searchableDeviceText(d).toLowerCase().includes(query);
        });
    }

    if (filtered.length === 0) {
        container.innerHTML = '<p>No matching devices.</p>';
        return;
    }

    container.innerHTML = filtered.map(device => {
        const deviceId = device.device_id;
        const deviceIdEnc = encArg(deviceId);
        const projection = projectionConfig.devices?.[deviceId] || {};
        const tools = device.tools || [];
        const state = device.online_state || (device.online ? 'online' : 'offline');
        const isOffline = state === 'offline' || state === 'retained-only' || state === 'stale';
        const disabled = isOffline ? 'disabled' : '';
        const statusClass = state === 'online' ? 'online' : 'offline';
        const glyph = deviceGlyph(device);
        const caps = deviceCapabilities(device);
        const outports = caps.outports;
        const inports = caps.inports;
        const ip = device.http_base || device.ip || device.last_status?.ip || '-';
        const detailId = safeDomId(deviceId);
        const activePreview = projection.enabled === false ? 'Hidden from MCP' : 'Visible to MCP';
        const visibilityAction = projection.enabled === false ? 'Show' : 'Hide';
        const portCount = outports.length + inports.length;
        const httpLink = device.http_base
            ? `<a class="btn micro" href="${escapeHtml(device.http_base)}" target="_blank" rel="noreferrer" ${isOffline ? 'aria-disabled="true"' : ''}>Open HTTP</a>`
            : '';
        const detailOpen = openDeviceDetails.has(deviceId) ? 'open' : '';

        return `
            <div class="device-card ${isOffline ? 'device-offline' : ''}">
                <div class="device-header">
                    <span class="device-glyph ${glyph.cls}">${glyph.text}</span>
                    <div class="device-info">
                        <p class="eyebrow">HAMPTER Device</p>
                        <h3>${escapeHtml(deviceDisplayName(device))}</h3>
                        <div class="device-id">${escapeHtml(deviceId)}</div>
                    </div>
                    <div class="device-controls">
                        <span class="status-chip ${statusClass}"><span class="led"></span>${escapeHtml(state)}</span>
                        <button class="btn btn-danger micro" onclick="forgetDevice(decodeURIComponent('${deviceIdEnc}'))">Delete</button>
                    </div>
                </div>
                <div class="device-state-line">
                    <span>${escapeHtml(ip)}</span>
                    <span>${tools.length} tools</span>
                    <span>${portCount} ports</span>
                    <span>RSSI ${escapeHtml(device.rssi ?? '-')}</span>
                </div>
                <details class="device-detail" data-device-id="${escapeHtml(deviceId)}" ${detailOpen} ontoggle="rememberDeviceDetail(this)">
                    <summary>Details</summary>
                    <div class="device-quick-controls">
                        <label class="device-alias-field">Alias
                            <input type="text" value="${escapeHtml(projection.device_alias || '')}" onchange="updateDeviceAlias(decodeURIComponent('${deviceIdEnc}'), this.value)" placeholder="Friendly name">
                        </label>
                        <label class="checkbox-inline"><input type="checkbox" ${projection.enabled !== false ? 'checked' : ''}
                            onchange="updateDeviceEnabled(decodeURIComponent('${deviceIdEnc}'), this.checked)"> ${escapeHtml(activePreview)}</label>
                        <button class="btn micro" onclick="setDeviceProjectionVisible(decodeURIComponent('${deviceIdEnc}'), ${projection.enabled === false})">${visibilityAction}</button>
                        ${httpLink}
                    </div>
                    <div class="detail-grid">
                        <section>
                            <h4>Tools</h4>
                            <div class="tool-list">
                                ${tools.map(tool => renderTool(deviceId, tool, projection.tools?.[tool.name] || {}, isOffline)).join('') || '<p>No tools announced.</p>'}
                            </div>
                        </section>
                        <section>
                            <h4>Ports</h4>
                            ${renderPortsPanel(outports, inports, isOffline)}
                        </section>
                        <section>
                            <h4>Capabilities</h4>
                            ${renderGenericDevicePanel(device, caps, isOffline, detailId)}
                        </section>
                    </div>
                    <details class="advanced-json">
                        <summary>Advanced JSON</summary>
                        <pre>${escapeHtml(JSON.stringify(device, null, 2))}</pre>
                    </details>
                </details>
            </div>
        `;
    }).join('');
}

function captureOpenDeviceDetails() {
    document.querySelectorAll('.device-detail[data-device-id]').forEach(detail => {
        const deviceId = detail.dataset.deviceId;
        if (!deviceId) return;
        if (detail.open) openDeviceDetails.add(deviceId);
        else openDeviceDetails.delete(deviceId);
    });
}

function rememberDeviceDetail(detail) {
    const deviceId = detail?.dataset?.deviceId;
    if (!deviceId) return;
    if (detail.open) openDeviceDetails.add(deviceId);
    else openDeviceDetails.delete(deviceId);
}

function renderTool(deviceId, tool, toolProjection, isOffline) {
    const disabled = isOffline ? 'disabled' : '';
    const deviceIdEnc = encArg(deviceId);
    const toolNameEnc = encArg(tool.name);
    return `
        <div class="tool-item">
            <div class="tool-head">
                <strong>${escapeHtml(tool.name)}</strong>
                <span>${escapeHtml(tool.description || 'No description')}</span>
            </div>
            <div class="tool-controls">
                <label class="checkbox-inline"><input type="checkbox" ${toolProjection.enabled !== false ? 'checked' : ''}
                    onchange="updateToolEnabled(decodeURIComponent('${deviceIdEnc}'), decodeURIComponent('${toolNameEnc}'), this.checked)" ${disabled}> Enabled</label>
                <input type="text" value="${escapeHtml(toolProjection.alias || '')}" onchange="updateToolAlias(decodeURIComponent('${deviceIdEnc}'), decodeURIComponent('${toolNameEnc}'), this.value)" placeholder="Alias" ${disabled}>
                <input type="text" value="${escapeHtml(toolProjection.description || '')}" onchange="updateToolDescription(decodeURIComponent('${deviceIdEnc}'), decodeURIComponent('${toolNameEnc}'), this.value)" placeholder="Custom description" ${disabled}>
                <button class="btn" onclick="testDeviceTool(decodeURIComponent('${deviceIdEnc}'), decodeURIComponent('${toolNameEnc}'))" ${disabled}>Test</button>
            </div>
        </div>
    `;
}

function renderPortsPanel(outports, inports, isOffline = false) {
    const outHtml = outports.map(port => {
        const portId = port.port_id || `${port.device_id}/${port.name || port.port_name}`;
        const shortName = port.port_name || port.name || splitPortId(portId).port_name;
        const latest = latestOutport(portId);
        return `<div class="port-row">
            <span class="port-badge out">${escapeHtml(shortName)}</span>
            <span>${escapeHtml(port.unit || port.units || '')}</span>
            <strong>${escapeHtml(formatLiveValue(latest?.value))}</strong>
            <small>${escapeHtml(latest?.last_seen || '-')}</small>
        </div>`;
    }).join('') || '<p>No outports announced.</p>';
    const inHtml = inports.map(port => {
        const portId = port.port_id || `${port.device_id}/${port.name || port.port_name}`;
        const shortName = port.port_name || port.name || splitPortId(portId).port_name;
        const latest = latestInport(portId);
        const disabled = isOffline ? 'disabled' : '';
        return `<div class="port-row">
            <span class="port-badge in">${escapeHtml(shortName)}</span>
            <span>${escapeHtml(port.range || port.policy || '')}</span>
            <strong>${escapeHtml(formatLiveValue(latest?.last_device_value ?? latest?.last_bridge_value))}</strong>
            <small>${escapeHtml(latest?.last_device_at || latest?.last_bridge_at || '-')}</small>
            <button class="btn micro" onclick="promptSetSignalValue('${escapeHtml(portId)}')" ${disabled}>Set</button>
        </div>`;
    }).join('') || '<p>No inports announced.</p>';
    return `
        <div class="port-group"><h5>OutPorts</h5>${outHtml}</div>
        <div class="port-group"><h5>InPorts</h5>${inHtml}</div>
    `;
}

function renderGenericDevicePanel(device, caps, isOffline, detailId) {
    const assetItems = normalizeAssets({ assets: caps.assets, response: device.last_tool_result || {} });
    const assetHtml = assetItems.length
        ? assetItems.slice(0, 3).map(asset => `
            <div class="asset-row">
                <span class="state-pill warn">${escapeHtml(asset.type || asset.mime_type || 'asset')}</span>
                <code>${escapeHtml(asset.url || asset.href || '')}</code>
            </div>
        `).join('')
        : '<p>No assets announced.</p>';
    const disabledNote = isOffline ? '<p>This device is not currently online, so tools and inport writes may fail.</p>' : '';
    return `
        <div class="capability-panel" id="capability-${escapeHtml(detailId)}">
            <div class="device-state-line">
                <span>${caps.tools.length} announced tools</span>
                <span>${caps.outports.length} outputs</span>
                <span>${caps.inports.length} inputs</span>
                <span>${assetItems.length} assets</span>
            </div>
            ${disabledNote}
            <div class="port-group">
                <h5>Assets</h5>
                ${assetHtml}
            </div>
        </div>
    `;
}

function hideDeviceProjection(deviceId) {
    setDeviceProjectionVisible(deviceId, false);
}

function setDeviceProjectionVisible(deviceId, visible) {
    ensureDeviceConfig(deviceId);
    projectionConfig.devices[deviceId].enabled = Boolean(visible);
    setDirty(true);
    renderDevices();
}

async function forgetDevice(deviceId) {
    const ok = confirm(`Delete ${deviceId} from HAMPTER Hub?\n\nIf it is still powered, it may appear again.`);
    if (!ok) return;
    try {
        const result = await fetchJson(`/api/devices/${encArg(deviceId)}`, { method: 'DELETE' });
        currentDevices = currentDevices.filter(device => device.device_id !== deviceId);
        if (projectionConfig.devices) delete projectionConfig.devices[deviceId];
        renderDevices();
        await Promise.all([
            loadToolsData({ silent: true }),
            loadSignalsData({ silent: true }),
            loadConnectionsData({ silent: true }),
        ]);
        showAlert(`Deleted ${deviceId}`, 'success');
        addActivity(`Deleted device ${deviceId}`);
        return result;
    } catch (e) {
        showAlert('Delete failed: ' + e.message, 'error');
    }
}

async function runDeviceTool(deviceId, toolName, args = {}, timeoutMs = 10000) {
    const result = await fetchJson(`/api/devices/${encArg(deviceId)}/tools/${encArg(toolName)}/run`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ args, timeout_ms: timeoutMs })
    });
    const response = result.response || {};
    const ok = result.ok && response.ok !== false;
    addActivity(`${deviceId}/${toolName} ${ok ? 'ok' : 'failed'}`, ok ? 'info' : 'error');
    return result;
}

async function testDeviceTool(deviceId, toolName) {
    try {
        const raw = prompt(`Arguments for ${toolName} as JSON`, '{}');
        if (raw === null) return;
        const args = raw.trim() ? JSON.parse(raw) : {};
        const result = await runDeviceTool(deviceId, toolName, args);
        const assets = normalizeAssets(result);
        const assetText = assets.length ? ` assets: ${assets.map(asset => asset.url || asset.href).filter(Boolean).join(', ')}` : '';
        showAlert(`${toolName} result: ${JSON.stringify(result.response || result).slice(0, 220)}${assetText}`, result.ok ? 'success' : 'error');
    } catch (e) {
        showAlert(`Tool test failed: ${e.message}`, 'error');
    }
}

async function setDeviceVar(portId, value) {
    try {
        const result = await fetchJson('/api/signals/set-value', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ target: portId, value: Number(value), source: 'ui-manual' })
        });
        showAlert(`Sent ${formatLiveValue(result.value)} to ${result.target}`, result.ok ? 'success' : 'error');
        await loadPortDebugData({ silent: true });
        if (activeTab === 'devices') await loadToolsData({ silent: true });
        if (activeTab === 'signals') await loadSignalsData({ silent: true });
    } catch (e) {
        showAlert(`Manual value failed: ${e.message}`, 'error');
    }
}

function normalizeAssets(result) {
    const candidates = [
        result?.assets,
        result?.response?.assets,
        result?.response?.result?.assets,
        result?.response?.result?.asset,
    ].flat().filter(Boolean);
    return candidates.filter(item => item && (item.url || item.href));
}

function renderGlobalSettings() {
    const devices = byId('auto-enable-devices');
    const tools = byId('auto-enable-tools');
    if (devices) devices.checked = projectionConfig.global?.auto_enable_new_devices !== false;
    if (tools) tools.checked = projectionConfig.global?.auto_enable_new_tools !== false;
}

function ensureDeviceConfig(deviceId) {
    if (!projectionConfig.devices) projectionConfig.devices = {};
    if (!projectionConfig.devices[deviceId]) {
        projectionConfig.devices[deviceId] = { enabled: true, device_alias: null, tools: {} };
    }
}

function ensureToolConfig(deviceId, toolName) {
    ensureDeviceConfig(deviceId);
    if (!projectionConfig.devices[deviceId].tools) projectionConfig.devices[deviceId].tools = {};
    if (!projectionConfig.devices[deviceId].tools[toolName]) {
        projectionConfig.devices[deviceId].tools[toolName] = { enabled: true, alias: null, description: null };
    }
}

function updateDeviceEnabled(deviceId, enabled) { ensureDeviceConfig(deviceId); projectionConfig.devices[deviceId].enabled = enabled; setDirty(true); }
function updateDeviceAlias(deviceId, alias) { ensureDeviceConfig(deviceId); projectionConfig.devices[deviceId].device_alias = alias || null; setDirty(true); }
function updateToolEnabled(deviceId, toolName, enabled) { ensureToolConfig(deviceId, toolName); projectionConfig.devices[deviceId].tools[toolName].enabled = enabled; setDirty(true); }
function updateToolAlias(deviceId, toolName, alias) { ensureToolConfig(deviceId, toolName); projectionConfig.devices[deviceId].tools[toolName].alias = alias || null; setDirty(true); }
function updateToolDescription(deviceId, toolName, desc) { ensureToolConfig(deviceId, toolName); projectionConfig.devices[deviceId].tools[toolName].description = desc || null; setDirty(true); }

async function saveProjectionConfig() {
    try {
        projectionConfig.global = {
            auto_enable_new_devices: document.getElementById('auto-enable-devices').checked,
            auto_enable_new_tools: document.getElementById('auto-enable-tools').checked
        };
        await fetchJson('/api/projection/config', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify(projectionConfig)
        });
        setDirty(false);
        showAlert('Projection configuration saved', 'success');
    } catch (e) {
        showAlert('Save failed: ' + e.message, 'error');
    }
}

async function reloadBridgeConfig() {
    try {
        const result = await fetchJson('/api/bridge/reload', { method: 'POST' });
        if (result.ok) {
            showAlert('Bridge configuration reloaded', 'success');
            await loadToolsData({ silent: true });
        } else {
            showAlert('Reload failed: ' + (result.error || 'unknown error'), 'error');
        }
    } catch (e) {
        showAlert('Reload failed: ' + e.message, 'error');
    }
}

async function restartBridge() {
    if (!confirm('Request local bridge restart now? Active requests may fail briefly.')) return;
    try {
        if (window.__TAURI__?.core?.invoke) {
            const service = hubStatusData?.mode === 'rust-core' ? 'rust-core' : 'bridge';
            await window.__TAURI__.core.invoke('restart_service', { service });
            showAlert('Bridge restart requested through Hub supervisor', 'success');
            return;
        }
        const result = await fetchJson('/api/bridge/reload', { method: 'POST' });
        if (result.ok) showAlert('Bridge config reloaded. Full restart is available in the Tauri Hub supervisor.', 'success');
        else showAlert('Restart not available: ' + (result.error || 'local supervisor not attached'), 'error');
    } catch (e) {
        showAlert('Restart failed: ' + e.message, 'error');
    }
}

async function loadMatrixData(options = {}) {
    if (inFlight.matrix) return;
    inFlight.matrix = true;
    try {
        portsData = await fetchJson('/api/ports');
        routingData = await fetchJson('/api/routing');
        renderMatrix();
        if (activeTab === 'signals') renderSignalColumns();
        if (!options.silent) addActivity('Routing matrix refreshed');
    } catch (e) {
        showAlert('Failed to load matrix data: ' + e.message, 'error');
    } finally {
        inFlight.matrix = false;
    }
}

function renderMatrix() {
    const outports = portsData.outports || [];
    const inports = portsData.inports || [];
    const matrix = routingData.matrix || {};

    document.getElementById('stat-outports').textContent = outports.length;
    document.getElementById('stat-inports').textContent = inports.length;
    document.getElementById('stat-connections').textContent = routingData.connection_count || 0;

    if (outports.length === 0 || inports.length === 0) {
        document.getElementById('routing-matrix').innerHTML = '<tr><td colspan="99">No ports available yet.</td></tr>';
        return;
    }

    let html = '<thead><tr><th>OutPort / InPort</th>';
    inports.forEach(inp => {
        html += `<th><span class="port-badge in">${escapeHtml(inp.port_id)}</span></th>`;
    });
    html += '</tr></thead><tbody>';

    outports.forEach(outp => {
        html += `<tr><td><span class="port-badge out">${escapeHtml(outp.port_id)}</span></td>`;
        inports.forEach(inp => {
            const cell = matrix[outp.port_id]?.[inp.port_id] || { connected: false };
            const connected = cell.connected;
            const enabled = cell.enabled !== false;

            let cellClass = 'matrix-cell';
            if (connected && enabled) cellClass += ' connected';
            else if (connected && !enabled) cellClass += ' disabled';
            if (cell.has_target_conflict) cellClass += ' conflict';

            html += `<td class="${cellClass}" onclick="toggleConnection(decodeURIComponent('${encArg(outp.port_id)}'), decodeURIComponent('${encArg(inp.port_id)}'), ${connected})">
                <div class="connection-dot ${connected ? 'dot-connected' : 'dot-empty'}"></div>
            </td>`;
        });
        html += '</tr>';
    });

    html += '</tbody>';
    document.getElementById('routing-matrix').innerHTML = html;
}

async function toggleConnection(source, target, isConnected) {
    try {
        if (isConnected) {
            await fetchJson('/api/routing/disconnect', {
                method: 'POST',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify({ source, target })
            });
            showAlert(`Disconnected ${source} -> ${target}`, 'success');
        } else {
            await fetchJson('/api/routing/connect', {
                method: 'POST',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify({ source, target, transform: {}, description: '' })
            });
            showAlert(`Connected ${source} -> ${target}`, 'success');
        }
        await loadMatrixData({ silent: true });
        await loadConnectionsData({ silent: true });
    } catch (e) {
        showAlert('Operation failed: ' + e.message, 'error');
    }
}

async function loadMockPortsData(options = {}) {
    if (inFlight.mock) return;
    inFlight.mock = true;
    try {
        mockPortData = await fetchJson('/api/mock-ports');
        renderMockPort();
        if (!options.silent) addActivity('Mock port refreshed');
    } catch (e) {
        showAlert('Failed to load mock port: ' + e.message, 'error');
    } finally {
        inFlight.mock = false;
    }
}

function preferredMockTarget() {
    const inports = portsData.inports || [];
    const current = document.getElementById('mock-target')?.value || '';
    if (current && inports.some(port => port.port_id === current)) return current;
    return inports[0]?.port_id || '';
}

function renderMockPort() {
    const statusEl = document.getElementById('mock-status');
    if (!statusEl) return;

    const cfg = mockPortData.config || {};
    const source = mockPortData.source || `${cfg.device_id || 'mock'}/${cfg.port_name || 'wave'}`;
    const value = mockPortData.last_value;
    const mode = cfg.mode || 'triangle';
    statusEl.textContent = `${source} ${mockPortData.running ? 'running' : 'idle'} value=${value === null || value === undefined ? '-' : Number(value).toFixed(3)} ${mode}`;

    const setIfFocusedElse = (id, val) => {
        const el = document.getElementById(id);
        if (el && document.activeElement !== el && val !== undefined && val !== null) el.value = val;
    };
    setIfFocusedElse('mock-port-name', cfg.port_name || 'wave');
    setIfFocusedElse('mock-mode', cfg.mode || 'triangle');
    setIfFocusedElse('mock-min', cfg.min_value ?? 0);
    setIfFocusedElse('mock-max', cfg.max_value ?? 4.18879);
    setIfFocusedElse('mock-period', cfg.period_sec ?? 5);
    setIfFocusedElse('mock-interval', cfg.interval_ms ?? 250);

    const target = document.getElementById('mock-target');
    if (target) {
        const selected = preferredMockTarget();
        target.innerHTML = (portsData.inports || []).map(port => {
            const valueAttr = escapeHtml(port.port_id);
            const selectedAttr = port.port_id === selected ? 'selected' : '';
            return `<option value="${valueAttr}" ${selectedAttr}>${escapeHtml(port.port_id)}</option>`;
        }).join('');
        if (!target.innerHTML) target.innerHTML = '<option value="">No inports</option>';
    }
}

function mockPayload() {
    const portName = (document.getElementById('mock-port-name')?.value || 'wave').trim() || 'wave';
    const mode = document.getElementById('mock-mode')?.value || 'triangle';
    const minValue = parseFloat(document.getElementById('mock-min')?.value || '0');
    const maxValue = parseFloat(document.getElementById('mock-max')?.value || '4.18879');
    const periodSec = parseFloat(document.getElementById('mock-period')?.value || '5');
    const intervalMs = parseInt(document.getElementById('mock-interval')?.value || '250', 10);

    if (![minValue, maxValue, periodSec, intervalMs].every(Number.isFinite)) {
        throw new Error('Mock values must be numeric');
    }

    return {
        device_id: 'mock',
        port_name: portName,
        mode,
        min_value: minValue,
        max_value: maxValue,
        period_sec: periodSec,
        interval_ms: intervalMs,
        description: 'Synthetic Hub outport'
    };
}

async function startMockPort() {
    try {
        mockPortData = await fetchJson('/api/mock-ports/start', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify(mockPayload())
        });
        showAlert('Mock port started', 'success');
        await loadSignalsData({ silent: true });
    } catch (e) {
        showAlert('Mock start failed: ' + e.message, 'error');
    }
}

async function stopMockPort() {
    try {
        mockPortData = await fetchJson('/api/mock-ports/stop', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({})
        });
        showAlert('Mock port stopped', 'success');
        renderMockPort();
    } catch (e) {
        showAlert('Mock stop failed: ' + e.message, 'error');
    }
}

async function connectMockPort() {
    const target = document.getElementById('mock-target')?.value || '';
    if (!target) {
        showAlert('Choose a target inport first', 'error');
        return;
    }
    try {
        const payload = mockPayload();
        if (!mockPortData.running || mockPortData.config?.port_name !== payload.port_name) {
            mockPortData = await fetchJson('/api/mock-ports/start', {
                method: 'POST',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify(payload)
            });
        }
        await fetchJson('/api/mock-ports/connect', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({
                target,
                description: `Mock ${mockPortData.source || 'mock/wave'} -> ${target}`,
                transform: {},
                enabled: true,
                exclusive_target: true
            })
        });
        showAlert(`Mock connected to ${target}`, 'success');
        await loadSignalsData({ silent: true });
    } catch (e) {
        showAlert('Mock connect failed: ' + e.message, 'error');
    }
}

async function emitMockValue(kind) {
    try {
        const payload = mockPayload();
        const value = kind === 'max' ? payload.max_value : payload.min_value;
        mockPortData = await fetchJson('/api/mock-ports/emit', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ ...payload, value })
        });
        showAlert(`Mock emitted ${value}`, 'success');
        await loadPortDebugData({ silent: true });
    } catch (e) {
        showAlert('Mock emit failed: ' + e.message, 'error');
    }
}

async function loadConnectionsData(options = {}) {
    if (inFlight.connections) return;
    inFlight.connections = true;
    try {
        portsData = await fetchJson('/api/ports');
        connections = await fetchJson('/api/routing/connections');
        renderConnections();
        if (activeTab === 'signals') renderSignalColumns();
        if (!options.silent) addActivity('Connections refreshed');
    } catch (e) {
        showAlert('Failed to load connections: ' + e.message, 'error');
    } finally {
        inFlight.connections = false;
    }
}

async function loadPortDebugData(options = {}) {
    if (inFlight.portDebug) return;
    inFlight.portDebug = true;
    try {
        const limit = parseInt(document.getElementById('port-debug-limit')?.value || '50', 10);
        portDebugData = await fetchJson(`/api/port-debug?limit=${Number.isFinite(limit) ? limit : 50}`);
        renderPortDebug();
        if (!options.silent) addActivity('Port debug refreshed');
    } catch (e) {
        showAlert('Failed to load port debug: ' + e.message, 'error');
    } finally {
        inFlight.portDebug = false;
    }
}

function renderPortDebug() {
    const stats = portDebugData.router_stats || {};
    const snapshot = portDebugData.snapshot || {};
    const latestOutports = snapshot.latest_outports || [];
    const latestInports = snapshot.latest_inports || [];
    const recentEvents = snapshot.recent_events || [];

    document.getElementById('port-queued').textContent = stats.queued ?? 0;
    document.getElementById('port-processed').textContent = stats.processed ?? 0;
    document.getElementById('port-routed').textContent = stats.total_routed ?? 0;
    document.getElementById('port-dropped').textContent = (stats.total_dropped ?? 0) + (stats.enqueue_dropped ?? 0);

    document.getElementById('port-debug-out-count').textContent = latestOutports.length;
    document.getElementById('port-debug-in-count').textContent = latestInports.length;
    document.getElementById('port-debug-event-count').textContent = recentEvents.length;

    const outContainer = document.getElementById('port-debug-outports');
    if (latestOutports.length === 0) {
        outContainer.innerHTML = '<p>No outport values observed yet.</p>';
    } else {
        outContainer.innerHTML = latestOutports.map(item => `
            <div class="debug-item">
                <div class="debug-item-head">
                    <span class="port-badge out">${escapeHtml(item.port_id)}</span>
                    <span class="debug-time">${escapeHtml(item.last_seen || '-')}</span>
                </div>
                <div class="debug-item-meta mono">value=${escapeHtml(item.value)} protocol=${escapeHtml(item.protocol || '-')}</div>
            </div>
        `).join('');
    }

    const inContainer = document.getElementById('port-debug-inports');
    if (latestInports.length === 0) {
        inContainer.innerHTML = '<p>No inport dispatch recorded yet.</p>';
    } else {
        inContainer.innerHTML = latestInports.map(item => `
            <div class="debug-item">
                <div class="debug-item-head">
                    <span class="port-badge in">${escapeHtml(item.port_id)}</span>
                    <span class="state-pill ${item.last_bridge_success ? 'on' : 'off'}">${item.last_bridge_success ? 'PUBLISHED' : 'FAILED'}</span>
                </div>
                <div class="debug-item-meta mono">value=${escapeHtml(item.last_bridge_value ?? '-')} transport=${escapeHtml(item.last_bridge_transport || '-')}</div>
                <div class="debug-item-sub">${escapeHtml(item.last_bridge_at || '-')}</div>
            </div>
        `).join('');
    }

    const eventsContainer = document.getElementById('port-debug-events');
    if (recentEvents.length === 0) {
        eventsContainer.innerHTML = '<p>No recent port events.</p>';
    } else {
        eventsContainer.innerHTML = recentEvents.slice().reverse().map(event => `
            <div class="event-row">
                <div class="event-top">
                    <span class="event-type">${escapeHtml(event.type)}</span>
                    <span class="debug-time">${escapeHtml(event.timestamp || '-')}</span>
                </div>
                <div class="event-body mono">${escapeHtml(formatPortEvent(event))}</div>
            </div>
        `).join('');
    }

    if (activeTab === 'signals') renderSignalColumns();
}

function formatPortEvent(event) {
    if (!event || !event.type) return '';
    if (event.type === 'outport_value') return `${event.port_id} value=${event.value} via ${event.protocol}`;
    if (event.type === 'inport_dispatch') return `${event.port_id} value=${event.value} transport=${event.transport} success=${event.success}`;
    if (event.type === 'route_result') return `${event.source_port_id} -> ${event.target_port_id} input=${event.input_value} output=${event.output_value} success=${event.success}`;
    if (event.type === 'route_queue') return `${event.source_port_id} value=${event.value} enqueued=${event.enqueued} queue=${event.queue_size}`;
    if (event.type === 'ports_announce') return `${event.device_id} outports=${event.outports} inports=${event.inports}`;
    return JSON.stringify(event);
}

function renderConnections() {
    const container = document.getElementById('connections-list');
    const query = (document.getElementById('connections-search')?.value || '').toLowerCase().trim();

    if (!connections || connections.length === 0) {
        container.innerHTML = '<p>No connections configured.</p>';
        return;
    }

    let list = connections;
    if (query) {
        list = connections.filter(conn => {
            const haystack = `${conn.source || ''} ${conn.target || ''} ${conn.description || ''}`.toLowerCase();
            return haystack.includes(query);
        });
    }

    if (list.length === 0) {
        container.innerHTML = '<p>No matching connections.</p>';
        return;
    }

    container.innerHTML = list.map(conn => {
        const transformStr = Object.keys(conn.transform || {}).length > 0 ? JSON.stringify(conn.transform) : 'none';
        const delivery = conn.last_delivery_status || 'waiting';
        const lastValue = formatLiveValue(conn.last_routed_value);
        const lastError = conn.last_error || '';
        const conflictText = conn.has_target_conflict
            ? `Conflict: ${conn.target_conflicts.join(', ')} also drive ${conn.target}`
            : '';
        const connIdEnc = encArg(conn.id);
        const sourceEnc = encArg(conn.source);
        const targetEnc = encArg(conn.target);
        return `
            <div class="connection-item">
                <div class="connection-main">
                    <span class="state-pill ${conn.enabled ? 'on' : 'off'}">${conn.enabled ? 'ON' : 'OFF'}</span>
                    <span class="port-badge out">${escapeHtml(conn.source)}</span>
                    <span class="arrow">-&gt;</span>
                    <span class="port-badge in">${escapeHtml(conn.target)}</span>
                </div>
                <div class="connection-meta">
                    <span>Transform: ${escapeHtml(transformStr)}</span>
                    <span>Last: ${escapeHtml(delivery)} value=${escapeHtml(lastValue)}</span>
                    ${conflictText ? `<span class="route-conflict">${escapeHtml(conflictText)}</span>` : ''}
                    ${lastError ? `<span>Error: ${escapeHtml(lastError)}</span>` : ''}
                    <span>${escapeHtml(conn.description || '')}</span>
                </div>
                <div class="connection-actions">
                    <button class="btn" onclick="editConnection(decodeURIComponent('${connIdEnc}'))">Edit</button>
                    <button class="btn btn-danger" onclick="quickDelete(decodeURIComponent('${connIdEnc}'), decodeURIComponent('${sourceEnc}'), decodeURIComponent('${targetEnc}'))">Delete</button>
                </div>
            </div>
        `;
    }).join('');
}

function renderSignalColumns() {
    renderSignalSources();
    renderSignalVariables();
    renderSignalEffects();
}

function renderSignalSources() {
    const container = byId('signal-sources');
    if (!container) return;
    const outports = portsData.outports || [];
    if (outports.length === 0) {
        container.innerHTML = '<p>No source ports announced yet.</p>';
        return;
    }
    container.innerHTML = outports.map(port => {
        const portId = port.port_id || `${port.device_id}/${port.name || port.port_name}`;
        const latest = latestOutport(portId);
        const activeConnections = (connections || []).filter(conn => conn.source === portId && conn.enabled !== false).length;
        return `
            <button class="signal-item" onclick="prefillConnectionSource('${escapeHtml(portId)}')">
                <span class="port-badge out">${escapeHtml(portId)}</span>
                <strong>${escapeHtml(formatLiveValue(latest?.value))}</strong>
                <small>${escapeHtml(port.unit || port.units || port.description || 'source')}</small>
                <span class="state-pill ${activeConnections ? 'on' : 'off'}">${activeConnections ? `${activeConnections} route` : 'idle'}</span>
            </button>
        `;
    }).join('');
}

function renderSignalVariables() {
    const container = byId('signal-variables');
    if (!container) return;
    const inports = portsData.inports || [];
    if (inports.length === 0) {
        container.innerHTML = '<p>No target variables announced yet.</p>';
        return;
    }
    container.innerHTML = inports.map(port => {
        const portId = port.port_id || `${port.device_id}/${port.name || port.port_name}`;
        const latest = latestInport(portId);
        const delivery = latest?.last_device_accepted === true
            ? 'acknowledged'
            : latest?.last_bridge_success === true
                ? 'dispatched'
                : 'waiting';
        return `
            <div class="signal-item variable-item">
                <span class="port-badge in">${escapeHtml(portId)}</span>
                <strong>${escapeHtml(formatLiveValue(latest?.last_device_value ?? latest?.last_bridge_value))}</strong>
                <small>${escapeHtml(port.description || port.policy || 'input variable')}</small>
                <span class="state-pill ${delivery === 'acknowledged' || delivery === 'dispatched' ? 'on' : 'warn'}">${escapeHtml(delivery)}</span>
                <button class="btn" onclick="promptSetSignalValue('${escapeHtml(portId)}')">Test value</button>
            </div>
        `;
    }).join('');
}

function renderSignalEffects() {
    const container = byId('signal-effects');
    if (!container) return;
    const effects = (currentDevices || []).filter(device => {
        const caps = deviceCapabilities(device);
        return caps.tools.length || caps.inports.length || caps.outports.length || caps.assets.length;
    });
    if (effects.length === 0) {
        container.innerHTML = '<p>No capability-announcing devices yet.</p>';
        return;
    }
    container.innerHTML = effects.map(device => {
        const caps = deviceCapabilities(device);
        const state = deviceState(device);
        const targetRoutes = (connections || []).filter(conn => String(conn.target || '').startsWith(`${device.device_id}/`) && conn.enabled !== false);
        return `
            <div class="signal-item">
                <strong>${escapeHtml(deviceDisplayName(device))}</strong>
                <small>${escapeHtml(deviceCapabilityLabel(device))} | ${escapeHtml(state)}</small>
                <span class="state-pill ${state === 'online' ? 'on' : 'off'}">${targetRoutes.length} active route</span>
                <p>${escapeHtml(caps.inports.length ? 'Accepts routed values through announced InPorts.' : 'No InPorts announced for routing targets.')}</p>
            </div>
        `;
    }).join('');
}

function prefillConnectionSource(portId) {
    showAddConnectionModal();
    const source = byId('modal-source');
    if (source) source.value = portId;
}

async function promptSetSignalValue(portId) {
    const raw = prompt(`Value for ${portId}`, '1.0');
    if (raw === null) return;
    const value = Number(raw);
    if (!Number.isFinite(value)) {
        showAlert('Value must be numeric', 'error');
        return;
    }
    await setDeviceVar(portId, value);
}

async function quickDelete(connectionId, source, target) {
    if (!confirm(`Delete connection ${source} -> ${target}?`)) return;
    try {
        await fetchJson('/api/routing/disconnect', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ connection_id: connectionId })
        });
        showAlert('Connection deleted', 'success');
        loadConnectionsData({ silent: true });
    } catch (e) {
        showAlert('Delete failed: ' + e.message, 'error');
    }
}

function showAddConnectionModal() {
    document.getElementById('modal-title').textContent = 'Add Connection';
    document.getElementById('modal-connection-id').value = '';
    document.getElementById('modal-source').innerHTML = (portsData.outports || []).map(p => `<option value="${escapeHtml(p.port_id)}">${escapeHtml(p.port_id)}</option>`).join('');
    document.getElementById('modal-target').innerHTML = (portsData.inports || []).map(p => `<option value="${escapeHtml(p.port_id)}">${escapeHtml(p.port_id)}</option>`).join('');
    document.getElementById('modal-scale').value = '';
    document.getElementById('modal-offset').value = '';
    document.getElementById('modal-threshold').value = '';
    document.getElementById('modal-enabled').value = 'true';
    document.getElementById('modal-description').value = '';
    document.getElementById('modal-delete-btn').style.display = 'none';
    document.getElementById('connection-modal').classList.add('show');
}

function editConnection(connectionId) {
    const conn = connections.find(c => c.id === connectionId);
    if (!conn) return;

    document.getElementById('modal-title').textContent = 'Edit Connection';
    document.getElementById('modal-connection-id').value = connectionId;
    document.getElementById('modal-source').innerHTML = (portsData.outports || []).map(p => `<option value="${escapeHtml(p.port_id)}" ${p.port_id === conn.source ? 'selected' : ''}>${escapeHtml(p.port_id)}</option>`).join('');
    document.getElementById('modal-target').innerHTML = (portsData.inports || []).map(p => `<option value="${escapeHtml(p.port_id)}" ${p.port_id === conn.target ? 'selected' : ''}>${escapeHtml(p.port_id)}</option>`).join('');
    document.getElementById('modal-scale').value = conn.transform?.scale ?? '';
    document.getElementById('modal-offset').value = conn.transform?.offset ?? '';
    document.getElementById('modal-threshold').value = conn.transform?.threshold ?? '';
    document.getElementById('modal-enabled').value = conn.enabled !== false ? 'true' : 'false';
    document.getElementById('modal-description').value = conn.description || '';
    document.getElementById('modal-delete-btn').style.display = 'inline-flex';
    document.getElementById('connection-modal').classList.add('show');
}

function closeModal() {
    document.getElementById('connection-modal').classList.remove('show');
}

async function saveConnection() {
    const id = document.getElementById('modal-connection-id').value;
    const source = document.getElementById('modal-source').value;
    const target = document.getElementById('modal-target').value;
    const scale = document.getElementById('modal-scale').value;
    const offset = document.getElementById('modal-offset').value;
    const threshold = document.getElementById('modal-threshold').value;
    const enabled = document.getElementById('modal-enabled').value === 'true';
    const description = document.getElementById('modal-description').value;

    const transform = {};
    if (scale) transform.scale = parseFloat(scale);
    if (offset) transform.offset = parseFloat(offset);
    if (threshold) {
        transform.threshold = parseFloat(threshold);
        transform.threshold_mode = 'above';
    }

    try {
        if (id) {
            await fetchJson(`/api/routing/connection/${id}`, {
                method: 'PUT',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify({ source, target, transform, enabled, description })
            });
            showAlert('Connection updated', 'success');
        } else {
            await fetchJson('/api/routing/connect', {
                method: 'POST',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify({ source, target, transform, enabled, description })
            });
            showAlert('Connection created', 'success');
        }
        closeModal();
        loadConnectionsData({ silent: true });
        loadMatrixData({ silent: true });
    } catch (e) {
        showAlert('Save failed: ' + e.message, 'error');
    }
}

async function deleteConnection() {
    const id = document.getElementById('modal-connection-id').value;
    if (!id || !confirm('Delete this connection?')) return;

    try {
        await fetchJson('/api/routing/disconnect', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ connection_id: id })
        });
        showAlert('Connection deleted', 'success');
        closeModal();
        loadConnectionsData({ silent: true });
    } catch (e) {
        showAlert('Delete failed: ' + e.message, 'error');
    }
}

async function loadVirtualToolsData(options = {}) {
    if (inFlight.virtual) return;
    inFlight.virtual = true;
    try {
        virtualToolsData = await fetchJson('/api/virtual-tools');
        currentDevices = await fetchJson('/api/devices');
        renderVirtualTools();
        if (!options.silent) addActivity('Virtual tools refreshed');
    } catch (e) {
        showAlert('Failed to load virtual tools: ' + e.message, 'error');
    } finally {
        inFlight.virtual = false;
    }
}

function renderVirtualTools() {
    const container = document.getElementById('virtual-tools-list');
    const tools = Object.entries(virtualToolsData || {});

    if (tools.length === 0) {
        container.innerHTML = '<p>No virtual tools configured.</p>';
        return;
    }

    container.innerHTML = tools.map(([name, def]) => {
        const bindings = def.bindings || [];
        const bindingsSummary = bindings.map(b => `${b.device_id}/${b.tool}`).join(', ') || 'No bindings';
        const nameEnc = encArg(name);

        return `
            <div class="device-card">
                <div class="device-header">
                    <div class="device-info">
                        <h3>${escapeHtml(name)}</h3>
                        <div class="device-id">${escapeHtml(def.description || 'No description')}</div>
                    </div>
                    <div class="connection-actions">
                        <button class="btn" onclick="editVirtualTool(decodeURIComponent('${nameEnc}'))">Edit</button>
                        <button class="btn btn-danger" onclick="quickDeleteVirtualTool(decodeURIComponent('${nameEnc}'))">Delete</button>
                    </div>
                </div>
                <div class="device-tools">
                    <strong>Bindings (${bindings.length})</strong>
                    <div class="connection-meta">${escapeHtml(bindingsSummary)}</div>
                </div>
            </div>
        `;
    }).join('');
}

function showAddVirtualToolModal() {
    document.getElementById('vt-modal-title').textContent = 'Add Virtual Tool';
    document.getElementById('vt-modal-name').value = '';
    document.getElementById('vt-modal-name').disabled = false;
    document.getElementById('vt-modal-description').value = '';
    document.getElementById('vt-modal-original-name').value = '';
    document.getElementById('vt-bindings-list').innerHTML = '';
    document.getElementById('vt-modal-delete-btn').style.display = 'none';
    vtBindingCounter = 0;
    document.getElementById('virtual-tool-modal').classList.add('show');
}

function editVirtualTool(name) {
    const vt = virtualToolsData[name];
    if (!vt) return;

    document.getElementById('vt-modal-title').textContent = 'Edit Virtual Tool';
    document.getElementById('vt-modal-name').value = name;
    document.getElementById('vt-modal-name').disabled = true;
    document.getElementById('vt-modal-description').value = vt.description || '';
    document.getElementById('vt-modal-original-name').value = name;
    document.getElementById('vt-modal-delete-btn').style.display = 'inline-flex';

    const bindingsContainer = document.getElementById('vt-bindings-list');
    bindingsContainer.innerHTML = '';
    vtBindingCounter = 0;
    (vt.bindings || []).forEach(binding => addVirtualToolBinding(binding.device_id, binding.tool));

    document.getElementById('virtual-tool-modal').classList.add('show');
}

function closeVirtualToolModal() {
    document.getElementById('virtual-tool-modal').classList.remove('show');
}

function addVirtualToolBinding(deviceId = '', toolName = '') {
    const container = document.getElementById('vt-bindings-list');
    const id = vtBindingCounter++;

    const deviceOptions = currentDevices
        .filter(d => d.online)
        .map(d => `<option value="${escapeHtml(d.device_id)}" ${d.device_id === deviceId ? 'selected' : ''}>${escapeHtml(d.name || d.device_id)}</option>`)
        .join('');

    const toolOptions = deviceId ? buildToolOptions(deviceId, toolName) : '<option value="">Select device first</option>';

    const bindingHtml = `
        <div class="form-row" id="vt-binding-${id}" style="margin-bottom: 10px; align-items: center;">
            <div class="form-group" style="flex: 1; margin-bottom: 0;">
                <select id="vt-binding-device-${id}" onchange="updateToolOptions(${id})">
                    <option value="">Select Device</option>
                    ${deviceOptions}
                </select>
            </div>
            <div class="form-group" style="flex: 1; margin-bottom: 0;">
                <select id="vt-binding-tool-${id}">${toolOptions}</select>
            </div>
            <button class="btn btn-danger" onclick="removeVirtualToolBinding(${id})" type="button">Delete</button>
        </div>
    `;
    container.insertAdjacentHTML('beforeend', bindingHtml);
}

function buildToolOptions(deviceId, selectedTool = '') {
    const device = currentDevices.find(d => d.device_id === deviceId);
    if (!device || !device.tools) return '<option value="">No tools</option>';

    return device.tools.map(t => `<option value="${escapeHtml(t.name)}" ${t.name === selectedTool ? 'selected' : ''}>${escapeHtml(t.name)}</option>`).join('');
}

function updateToolOptions(id) {
    const deviceId = document.getElementById(`vt-binding-device-${id}`).value;
    const toolSelect = document.getElementById(`vt-binding-tool-${id}`);
    toolSelect.innerHTML = deviceId ? buildToolOptions(deviceId) : '<option value="">Select device first</option>';
}

function removeVirtualToolBinding(id) {
    const el = document.getElementById(`vt-binding-${id}`);
    if (el) el.remove();
}

function collectBindings() {
    const bindings = [];
    document.querySelectorAll('[id^="vt-binding-"]').forEach(row => {
        const id = row.id.replace('vt-binding-', '');
        const deviceId = document.getElementById(`vt-binding-device-${id}`)?.value;
        const toolName = document.getElementById(`vt-binding-tool-${id}`)?.value;
        if (deviceId && toolName) bindings.push({ device_id: deviceId, tool: toolName });
    });
    return bindings;
}

async function saveVirtualTool() {
    const originalName = document.getElementById('vt-modal-original-name').value;
    const name = document.getElementById('vt-modal-name').value.trim();
    const description = document.getElementById('vt-modal-description').value.trim();
    const bindings = collectBindings();

    if (!name) {
        showAlert('Name is required', 'error');
        return;
    }

    try {
        const data = { name, description, bindings };
        if (originalName) {
            await fetchJson(`/api/virtual-tools/${originalName}`, {
                method: 'PUT',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify(data)
            });
            showAlert('Virtual tool updated', 'success');
        } else {
            await fetchJson('/api/virtual-tools', {
                method: 'POST',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify(data)
            });
            showAlert('Virtual tool created', 'success');
        }
        closeVirtualToolModal();
        loadVirtualToolsData({ silent: true });
    } catch (e) {
        showAlert('Save failed: ' + e.message, 'error');
    }
}

async function deleteVirtualTool() {
    const name = document.getElementById('vt-modal-original-name').value;
    if (!name || !confirm(`Delete virtual tool "${name}"?`)) return;

    try {
        await fetchJson(`/api/virtual-tools/${name}`, { method: 'DELETE' });
        showAlert('Virtual tool deleted', 'success');
        closeVirtualToolModal();
        loadVirtualToolsData({ silent: true });
    } catch (e) {
        showAlert('Delete failed: ' + e.message, 'error');
    }
}

async function quickDeleteVirtualTool(name) {
    if (!confirm(`Delete virtual tool "${name}"?`)) return;
    try {
        await fetchJson(`/api/virtual-tools/${name}`, { method: 'DELETE' });
        showAlert('Virtual tool deleted', 'success');
        loadVirtualToolsData({ silent: true });
    } catch (e) {
        showAlert('Delete failed: ' + e.message, 'error');
    }
}

window.onbeforeunload = function (e) {
    if (projectionDirty) {
        e.preventDefault();
        e.returnValue = '';
    }
};

window.onload = async function () {
    setDirty(false);
    connectRealtime();
    await loadHomeData();
    addActivity('HAMPTER Hub ready');
};
