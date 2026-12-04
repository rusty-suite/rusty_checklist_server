//! Découverte des serveurs Rusty Checklist du réseau local (client lourd).
//!
//! Chaque serveur annonce le service [`super::SERVICE_TYPE`] par mDNS avec l'empreinte de
//! son certificat. La recherche tourne dans un fil séparé (elle dure quelques secondes) ;
//! l'interface relève le résultat avec [`Discovery::poll`]. L'empreinte annoncée permet de
//! vérifier, dans le navigateur, que le certificat présenté est bien celui du serveur.

use std::net::IpAddr;
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

/// Durée d'écoute d'une recherche.
const BROWSE_TIME: Duration = Duration::from_secs(3);

/// Un serveur trouvé.
#[derive(Clone, Debug, PartialEq)]
pub struct Remote {
    /// Nom annoncé (instance mDNS, sans le type de service).
    pub name: String,
    /// Adresses à ouvrir, la plus lisible d'abord (`<machine>.local`, puis les IP).
    pub urls: Vec<String>,
    /// Empreinte SHA-256 du certificat annoncée par le serveur (vide si absente).
    pub fingerprint: String,
}

/// État d'une recherche, gardé par la page « Serveur ».
#[derive(Default)]
pub struct Discovery {
    rx: Option<Receiver<Result<Vec<Remote>, String>>>,
    pub found: Vec<Remote>,
    pub error: Option<String>,
    /// Au moins une recherche terminée (pour distinguer « rien trouvé » de « pas cherché »).
    pub done: bool,
}

impl Discovery {
    pub fn searching(&self) -> bool {
        self.rx.is_some()
    }

    /// Lance une recherche (sans effet si une est déjà en cours) ; `ctx` est redessiné à la fin.
    pub fn start(&mut self, ctx: &egui::Context) {
        if self.rx.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new().name("rcl-discovery".into()).spawn(move || {
            let result = rusty_server::mdns::browse(super::SERVICE_TYPE, BROWSE_TIME).map(|list| list.into_iter().map(to_remote).collect());
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        match spawned {
            Ok(_) => self.rx = Some(rx),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    /// Relève le résultat d'une recherche terminée.
    pub fn poll(&mut self) {
        let Some(rx) = &self.rx else { return };
        match rx.try_recv() {
            Ok(result) => {
                match result {
                    Ok(mut list) => {
                        list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
                        self.found = list;
                        self.error = None;
                    }
                    Err(e) => self.error = Some(e),
                }
                self.rx = None;
                self.done = true;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.rx = None,
        }
    }
}

fn to_remote(f: rusty_server::mdns::Found) -> Remote {
    let fingerprint = f.properties.iter().find(|(k, _)| k == "fingerprint").map(|(_, v)| v.clone()).unwrap_or_default();
    let name = f.instance.split("._").next().unwrap_or(&f.instance).to_string();
    Remote { name, urls: urls_of(&f.host, &f.addresses, f.port), fingerprint }
}

/// Adresses HTTPS d'un serveur : nom `.local` (sans le point final DNS), puis IPv4, puis IPv6.
pub fn urls_of(host: &str, addresses: &[IpAddr], port: u16) -> Vec<String> {
    let mut urls = Vec::new();
    let host = host.trim_end_matches('.');
    if !host.is_empty() {
        urls.push(format!("https://{host}:{port}/"));
    }
    let mut ips: Vec<&IpAddr> = addresses.iter().collect();
    ips.sort_by_key(|ip| ip.is_ipv6());
    for ip in ips {
        // Les adresses IPv6 de lien local demandent une zone : inutilisables dans un navigateur.
        if let IpAddr::V6(v6) = ip {
            if v6.segments()[0] & 0xffc0 == 0xfe80 {
                continue;
            }
            urls.push(format!("https://[{v6}]:{port}/"));
        } else {
            urls.push(format!("https://{ip}:{port}/"));
        }
    }
    urls
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_ordered_and_usable() {
        let ips: Vec<IpAddr> = vec!["fe80::1".parse().unwrap(), "2001:db8::5".parse().unwrap(), "192.168.1.20".parse().unwrap()];
        let urls = urls_of("poste.local.", &ips, 8445);
        assert_eq!(urls, vec!["https://poste.local:8445/", "https://192.168.1.20:8445/", "https://[2001:db8::5]:8445/"]);
    }

    #[test]
    fn remote_reads_fingerprint_and_name() {
        let f = rusty_server::mdns::Found {
            instance: "Rusty Checklist._rusty-checklist._tcp.local.".into(),
            host: "poste.local.".into(),
            addresses: vec![],
            port: 8445,
            properties: vec![("path".into(), "/".into()), ("fingerprint".into(), "AB:CD".into())],
        };
        let r = to_remote(f);
        assert_eq!((r.name.as_str(), r.fingerprint.as_str()), ("Rusty Checklist", "AB:CD"));
    }
}
