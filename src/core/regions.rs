//! Steam's download regions (content cells).

/// One entry of Steam's download region list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    /// Cell id, as Steam's servers expect.
    pub id: u32,
    /// Steam's key, e.g. `de_hamburg`.
    pub key: &'static str,
}

const fn region(id: u32, key: &'static str) -> Region {
    Region { id, key }
}

/// `sao_paulo` to `Sao Paulo`.
fn title_case(words: &str) -> String {
    let words: Vec<String> = words
        .split('_')
        .map(|word| {
            let (first, rest) = word.split_at(word.len().min(1));
            first.to_ascii_uppercase() + rest
        })
        .collect();
    words.join(" ")
}

impl Region {
    /// Country code and city key, if split.
    fn parts(&self) -> Option<(&'static str, &'static str)> {
        self.key.split_once('_').filter(|(code, _)| code.len() == 2)
    }

    /// `DE`, or `Puerto Rico` without a city.
    pub fn area(&self) -> String {
        self.parts()
            .map_or_else(|| title_case(self.key), |(code, _)| code.to_uppercase())
    }

    /// City, unless the region has none.
    pub fn city(&self) -> Option<String> {
        self.parts().map(|(_, city)| title_case(city))
    }

    /// `DE - Hamburg`.
    pub fn name(&self) -> String {
        match self.city() {
            Some(city) => format!("{} - {city}", self.area()),
            None => self.area(),
        }
    }
}

/// Region with this cell id.
pub fn by_id(id: u32) -> Option<&'static Region> {
    REGIONS.iter().find(|r| r.id == id)
}

/// Lowercase letters and digits only.
fn fold(text: &str) -> String {
    text.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Region for a key, label, city, country or id.
pub fn find(query: &str) -> Result<&'static Region, String> {
    let query = query.trim();
    if let Ok(id) = query.parse::<u32>() {
        return by_id(id).ok_or_else(|| format!("no download region has id {id}"));
    }
    let wanted = fold(query);
    if let Some(exact) = REGIONS.iter().find(|r| fold(r.key) == wanted) {
        return Ok(exact);
    }
    let matches: Vec<_> = REGIONS
        .iter()
        .filter(|r| {
            r.parts()
                .is_some_and(|(code, city)| code == wanted || fold(city) == wanted)
        })
        .collect();
    match matches[..] {
        [] => Err(format!("no download region matches `{query}`")),
        [only] => Ok(only),
        _ => {
            let keys: Vec<_> = matches.iter().map(|r| r.key).collect();
            Err(format!("`{query}` has several cities: {}", keys.join(", ")))
        }
    }
}

/// From app 7's `client_cell_list`, sorted by key.
pub const REGIONS: &[Region] = &[
    region(116, "ar_buenosaires"),
    region(92, "at_vienna"),
    region(54, "au_adelaide"),
    region(51, "au_brisbane"),
    region(53, "au_melbourne"),
    region(55, "au_perth"),
    region(52, "au_sydney"),
    region(224, "br_belem"),
    region(220, "br_belohorizonte"),
    region(154, "br_brasilia"),
    region(222, "br_campogrande"),
    region(219, "br_cuiaba"),
    region(221, "br_curitiba"),
    region(223, "br_manaus"),
    region(156, "br_portoalegre"),
    region(153, "br_recife"),
    region(155, "br_rio"),
    region(225, "br_salvador"),
    region(25, "br_sao_paulo"),
    region(134, "ca_calgary"),
    region(133, "ca_edmonton"),
    region(81, "ca_montreal"),
    region(136, "ca_ottawa"),
    region(20, "ca_toronto"),
    region(94, "ca_vancouver"),
    region(135, "ca_winnipeg"),
    region(117, "cl_santiago"),
    region(46, "cn_beijing"),
    region(171, "cn_changsha"),
    region(48, "cn_chengdu"),
    region(204, "cn_chongqing"),
    region(206, "cn_dalian"),
    region(202, "cn_dongguan"),
    region(148, "cn_guangzhou"),
    region(198, "cn_hangzhou"),
    region(166, "cn_harbin"),
    region(33, "cn_hongkong"),
    region(167, "cn_kunming"),
    region(200, "cn_nanjing"),
    region(211, "cn_nanning"),
    region(199, "cn_ningbo"),
    region(168, "cn_qingdao"),
    region(47, "cn_shanghai"),
    region(205, "cn_shenyang"),
    region(201, "cn_shenzhen"),
    region(197, "cn_suzhou"),
    region(203, "cn_tianjin"),
    region(169, "cn_urumqi"),
    region(159, "cn_wuhan"),
    region(160, "cn_xian"),
    region(170, "cn_zhengzhou"),
    region(119, "co_bogota"),
    region(42, "cz_prague"),
    region(90, "de_berlin"),
    region(87, "de_dusseldorf"),
    region(5, "de_frankfurt"),
    region(89, "de_hamburg"),
    region(91, "de_munich"),
    region(41, "dk_copenhagen"),
    region(125, "eg_cairo"),
    region(186, "es_barcelona"),
    region(40, "es_madrid"),
    region(188, "es_malaga"),
    region(187, "es_valencia"),
    region(68, "fi_helsinki"),
    region(96, "fr_marseille"),
    region(14, "fr_paris"),
    region(43, "gr_athens"),
    region(93, "hu_budapest"),
    region(69, "ie_dublin"),
    region(143, "in_bangalore"),
    region(141, "in_chennai"),
    region(142, "in_delhi"),
    region(144, "in_hyderabad"),
    region(44, "in_jakarta"),
    region(145, "in_kolkata"),
    region(36, "in_mumbai"),
    region(184, "it_milan"),
    region(37, "it_rome"),
    region(181, "jp_fukuoka"),
    region(179, "jp_nagoya"),
    region(180, "jp_osaka"),
    region(177, "jp_sapporo"),
    region(178, "jp_sendai"),
    region(32, "jp_tokyo"),
    region(131, "ke_nairobi"),
    region(182, "kr_busan"),
    region(8, "kr_seoul"),
    region(217, "kz_almaty"),
    region(218, "lv_riga"),
    region(132, "ma_rabat"),
    region(115, "mx_mexicocity"),
    region(72, "my_kualalumpur"),
    region(130, "ng_lagos"),
    region(15, "nl_amsterdam"),
    region(67, "no_oslo"),
    region(22, "nz_auckland"),
    region(118, "pe_lima"),
    region(210, "ph_baguio"),
    region(208, "ph_cebu"),
    region(209, "ph_davao"),
    region(45, "ph_manila"),
    region(128, "pk_karachi"),
    region(183, "pl_katowice"),
    region(38, "pl_warsaw"),
    region(16, "ro_bucharest"),
    region(157, "ru_irkutsk"),
    region(151, "ru_kazan"),
    region(7, "ru_moscow"),
    region(62, "ru_novosibirsk"),
    region(150, "ru_rostov"),
    region(149, "ru_stpetersburg"),
    region(152, "ru_vladivostok"),
    region(39, "ru_yekaterinburg"),
    region(126, "sa_riyadh"),
    region(176, "se_goteborg"),
    region(175, "se_malmo"),
    region(66, "se_stockholm"),
    region(34, "th_bangkok"),
    region(189, "tr_ankara"),
    region(124, "tr_istanbul"),
    region(190, "tr_izmir"),
    region(9, "tw_taiwan"),
    region(127, "ua_dubai"),
    region(193, "ua_kharkiv"),
    region(73, "ua_kiev"),
    region(192, "ua_lviv"),
    region(191, "ua_odessa"),
    region(216, "ua_sevastopol"),
    region(4, "uk_london"),
    region(85, "uk_manchester"),
    region(147, "us_anchorage"),
    region(50, "us_atlanta"),
    region(207, "us_austin"),
    region(82, "us_boston"),
    region(84, "us_charlotte"),
    region(1, "us_chicago"),
    region(95, "us_columbus"),
    region(65, "us_dallas"),
    region(63, "us_dc"),
    region(49, "us_denver"),
    region(79, "us_detroit"),
    region(146, "us_honolulu"),
    region(78, "us_houston"),
    region(64, "us_la"),
    region(12, "us_miami"),
    region(76, "us_minneapolis"),
    region(2, "us_newyork"),
    region(83, "us_philadelphia"),
    region(11, "us_phoenix"),
    region(80, "us_pittsburgh"),
    region(75, "us_sacramento"),
    region(74, "us_sandiego"),
    region(10, "us_sanjose"),
    region(31, "us_seattle"),
    region(77, "us_stlouis"),
    region(97, "za_capetown"),
    region(26, "za_johannesburg"),
    region(165, "belarus"),
    region(86, "belgium"),
    region(164, "bolivia"),
    region(194, "bulgaria"),
    region(70, "cambodia"),
    region(212, "canary_islands"),
    region(172, "caucasus"),
    region(173, "central_asia"),
    region(195, "croatia"),
    region(163, "ecuador"),
    region(226, "guam"),
    region(29, "iceland"),
    region(30, "israel"),
    region(158, "kazakhstan"),
    region(215, "kuwait"),
    region(196, "lithuania"),
    region(129, "luxembourg"),
    region(213, "maritius"),
    region(161, "mongolia"),
    region(174, "pacific_islands"),
    region(139, "panama"),
    region(185, "portugal"),
    region(140, "puerto_rico"),
    region(214, "reunion"),
    region(35, "singapore"),
    region(88, "switzerland"),
    region(162, "venezuela"),
    region(71, "vietnam"),
];

#[cfg(test)]
mod tests;
