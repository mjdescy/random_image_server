use random_image_core::db::User;

/// Escape text for safe inclusion in HTML content and attributes.
pub(crate) fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn layout(title: &str, body: &str) -> String {
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"color-scheme\" content=\"dark\">\n\
         <title>{}</title>\n<link rel=\"stylesheet\" href=\"/static/style.css\">\n\
         </head>\n<body class=\"page\">\n{}</body>\n</html>\n",
        escape_html(title),
        body
    )
}

fn error_box(error: Option<&str>) -> String {
    match error {
        Some(message) if !message.is_empty() => {
            format!(
                "<p class=\"error\" role=\"alert\">{}</p>\n",
                escape_html(message)
            )
        }
        _ => String::new(),
    }
}

/// Login page.
pub(crate) fn login_page(error: Option<&str>) -> String {
    let body = format!(
        "<main class=\"card\">\n<h1>Random Image Server</h1>\n\
         <h2>Sign in</h2>\n{}\
         <form method=\"post\" action=\"/login\">\n\
         <label>Username <input type=\"text\" name=\"username\" autocomplete=\"username\" required autofocus></label>\n\
         <label>Password <input type=\"password\" name=\"password\" autocomplete=\"current-password\" required></label>\n\
         <label class=\"check\"><input type=\"checkbox\" name=\"remember\" value=\"1\" checked> Remember me on this device</label>\n\
         <button type=\"submit\">Sign in</button>\n</form>\n</main>\n",
        error_box(error)
    );
    layout("Sign in", &body)
}

/// First-visit setup page (creates the administrator account).
pub(crate) fn setup_page(error: Option<&str>) -> String {
    let body = format!(
        "<main class=\"card\">\n<h1>Random Image Server</h1>\n\
         <h2>Create administrator account</h2>\n\
         <p class=\"muted\">No administrator exists yet. Create the administrator account to finish setting up the server.</p>\n{}\
         <form method=\"post\" action=\"/setup\">\n\
         <label>Username <input type=\"text\" name=\"username\" autocomplete=\"username\" required autofocus></label>\n\
         <label>Password <input type=\"password\" name=\"password\" autocomplete=\"new-password\" minlength=\"8\" required></label>\n\
         <label>Confirm password <input type=\"password\" name=\"confirm\" autocomplete=\"new-password\" minlength=\"8\" required></label>\n\
         <label class=\"check\"><input type=\"checkbox\" name=\"remember\" value=\"1\" checked> Remember me on this device</label>\n\
         <button type=\"submit\">Create administrator</button>\n</form>\n</main>\n",
        error_box(error)
    );
    layout("Set up administrator", &body)
}

/// Image viewer page. The full display order is embedded in the document so
/// the browser can switch images without another request.
pub(crate) fn viewer_page(order: &[i64], fit_mode: &str) -> String {
    let fit = if fit_mode == "cover" {
        "cover"
    } else {
        "contain"
    };
    let order_json = serde_json::to_string(order).unwrap_or_else(|_| "[]".to_string());
    let empty = order.is_empty();
    let preload = match order.first() {
        Some(first) => format!("<link rel=\"preload\" as=\"image\" href=\"/img/{first}\">\n"),
        None => String::new(),
    };
    let image = match order.first() {
        Some(first) => format!(
            "<img id=\"image\" src=\"/img/{first}\" alt=\"\" draggable=\"false\" decoding=\"async\">\n"
        ),
        None => String::new(),
    };
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1, maximum-scale=1, user-scalable=no, viewport-fit=cover\">\n\
         <meta name=\"color-scheme\" content=\"dark\">\n<title>Random Images</title>\n\
         <link rel=\"stylesheet\" href=\"/static/style.css\">\n{preload}\
         </head>\n<body class=\"viewer fit-{fit}{empty_class}\">\n\
         <main id=\"stage\">\n{image}<div id=\"empty\"{empty_attr}>No images available.</div>\n</main>\n\
         <button id=\"prev\" class=\"arrow arrow-prev\" type=\"button\" aria-label=\"Previous image\" tabindex=\"-1\">&#10094;</button>\n\
         <button id=\"next\" class=\"arrow arrow-next\" type=\"button\" aria-label=\"Next image\" tabindex=\"-1\">&#10095;</button>\n\
         <script>window.__IMAGE_ORDER__ = {order_json};</script>\n\
         <script src=\"/static/app.js\" defer></script>\n\
         </body>\n</html>\n",
        empty_class = if empty { " empty" } else { "" },
        empty_attr = if empty { "" } else { " hidden" },
    )
}

/// Per-user image settings page.
pub(crate) fn settings_page(
    user: &User,
    libraries: &[String],
    disabled: &[String],
    error: Option<&str>,
) -> String {
    let mut library_inputs = String::new();
    if libraries.is_empty() {
        library_inputs.push_str("<p class=\"muted\">No image libraries are configured.</p>\n");
    } else {
        for library in libraries {
            let checked = if disabled.iter().any(|d| d == library) {
                ""
            } else {
                " checked"
            };
            library_inputs.push_str(&format!(
                "<label class=\"check\"><input type=\"checkbox\" name=\"library\" value=\"{}\"{}> {}</label>\n",
                escape_html(library),
                checked,
                escape_html(library)
            ));
        }
    }
    let contain_selected = if user.fit_mode == "cover" {
        ""
    } else {
        " selected"
    };
    let cover_selected = if user.fit_mode == "cover" {
        " selected"
    } else {
        ""
    };
    let admin_link = if user.is_admin {
        "<a href=\"/admin/users\">Manage users</a>"
    } else {
        ""
    };
    let body = format!(
        "<main class=\"card wide\">\n<h1>Image settings</h1>\n\
         <p class=\"muted\">Signed in as <strong>{}</strong>.</p>\n{}\
         <form method=\"post\" action=\"/settings\">\n\
         <label>Image fit\n<select name=\"fit_mode\">\n\
         <option value=\"contain\"{contain_selected}>Contain (show whole image)</option>\n\
         <option value=\"cover\"{cover_selected}>Cover (fill screen)</option>\n\
         </select>\n</label>\n\
         <fieldset>\n<legend>Libraries</legend>\n{library_inputs}</fieldset>\n\
         <button type=\"submit\">Save settings</button>\n</form>\n\
         <nav><a href=\"/\">View images</a>{admin_link}\
         <form class=\"inline\" method=\"post\" action=\"/logout\"><button type=\"submit\" class=\"link\">Sign out</button></form></nav>\n\
         </main>\n",
        escape_html(&user.username),
        error_box(error),
        admin_link = admin_link,
    );
    layout("Image settings", &body)
}

/// Administrator user management page.
pub(crate) fn admin_users_page(
    admin: &User,
    users: &[User],
    admin_count: i64,
    error: Option<&str>,
) -> String {
    let mut rows = String::new();
    for user in users {
        let role = if user.is_admin {
            "Administrator"
        } else {
            "User"
        };
        let mut actions = String::new();
        if user.id != admin.id && (!user.is_admin || admin_count > 1) {
            actions = format!(
                "<form class=\"inline\" method=\"post\" action=\"/admin/users/{}/delete\">\
                 <button type=\"submit\" class=\"danger\">Delete</button></form>",
                user.id
            );
        }
        rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td></tr>\n",
            escape_html(&user.username),
            role,
            actions
        ));
    }
    let body = format!(
        "<main class=\"card wide\">\n<h1>User accounts</h1>\n\
         <p class=\"muted\">Signed in as <strong>{}</strong>.</p>\n{}\
         <table>\n<thead><tr><th>Username</th><th>Role</th><th>Actions</th></tr></thead>\n\
         <tbody>\n{rows}</tbody>\n</table>\n\
         <h2>Create user</h2>\n\
         <form method=\"post\" action=\"/admin/users\">\n\
         <label>Username <input type=\"text\" name=\"username\" required></label>\n\
         <label>Password <input type=\"password\" name=\"password\" minlength=\"8\" required></label>\n\
         <label class=\"check\"><input type=\"checkbox\" name=\"admin\" value=\"1\"> Administrator</label>\n\
         <button type=\"submit\">Create user</button>\n</form>\n\
         <nav><a href=\"/\">View images</a><a href=\"/settings\">Image settings</a>\
         <form class=\"inline\" method=\"post\" action=\"/logout\"><button type=\"submit\" class=\"link\">Sign out</button></form></nav>\n\
         </main>\n",
        escape_html(&admin.username),
        error_box(error),
    );
    layout("User accounts", &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_user(id: i64, name: &str, is_admin: bool) -> User {
        User {
            id,
            username: name.to_string(),
            is_admin,
            fit_mode: "contain".to_string(),
            created_at: 0,
        }
    }

    #[test]
    fn escapes_html_special_characters() {
        assert_eq!(
            escape_html("<script>alert(\"x&y\")</script>'"),
            "&lt;script&gt;alert(&quot;x&amp;y&quot;)&lt;/script&gt;&#39;"
        );
        assert_eq!(escape_html("plain text"), "plain text");
    }

    #[test]
    fn login_and_setup_pages_render_forms() {
        let login = login_page(None);
        assert!(login.contains("action=\"/login\""));
        assert!(login.contains("name=\"password\""));
        assert!(login.contains("name=\"remember\""));
        assert!(login.contains("Remember me on this device"));
        let login_err = login_page(Some("<bad>"));
        assert!(login_err.contains("&lt;bad&gt;"));

        let setup = setup_page(None);
        assert!(setup.contains("action=\"/setup\""));
        assert!(setup.contains("name=\"confirm\""));
        assert!(setup.contains("name=\"remember\""));
        assert!(setup_page(Some("oops")).contains("oops"));
    }

    #[test]
    fn viewer_page_embeds_order_and_first_image() {
        let html = viewer_page(&[7, 3, 9], "cover");
        assert!(html.contains("window.__IMAGE_ORDER__ = [7,3,9];"));
        assert!(html.contains("src=\"/img/7\""));
        assert!(html.contains("href=\"/img/7\""));
        assert!(html.contains("fit-cover"));
        assert!(html.contains("rel=\"preload\""));
        assert!(!html.contains(" empty"));
    }

    #[test]
    fn viewer_page_handles_empty_order() {
        let html = viewer_page(&[], "contain");
        assert!(html.contains("window.__IMAGE_ORDER__ = [];"));
        assert!(html.contains("class=\"viewer fit-contain empty\""));
        assert!(html.contains("No images available."));
        assert!(!html.contains("rel=\"preload\""));
        // Unknown fit mode falls back to contain.
        assert!(viewer_page(&[1], "weird").contains("fit-contain"));
    }

    #[test]
    fn settings_page_reflects_selection() {
        let user = test_user(1, "admin", true);
        let libraries = vec!["a".to_string(), "b<".to_string()];
        let disabled = vec!["b<".to_string()];
        let html = settings_page(&user, &libraries, &disabled, None);
        assert!(html.contains("value=\"a\" checked"));
        assert!(html.contains("value=\"b&lt;\""));
        assert!(!html.contains("value=\"b&lt;\" checked"));
        assert!(html.contains("Manage users"));
        assert!(html.contains("value=\"contain\" selected"));
        let cover_user = User {
            fit_mode: "cover".to_string(),
            ..user
        };
        let html = settings_page(&cover_user, &[], &[], Some("problem"));
        assert!(html.contains("value=\"cover\" selected"));
        assert!(html.contains("No image libraries are configured."));
        assert!(html.contains("problem"));
    }

    #[test]
    fn admin_page_shows_delete_rules() {
        let admin = test_user(1, "admin", true);
        let user = test_user(2, "alice", false);
        let admin2 = test_user(3, "boss", true);
        let users = vec![admin.clone(), user, admin2];
        let html = admin_users_page(&admin, &users, 2, None);
        assert!(html.contains("/admin/users/2/delete"));
        assert!(html.contains("/admin/users/3/delete"));
        // Never renders a delete button for the signed-in admin.
        assert!(!html.contains("/admin/users/1/delete"));
        assert!(html.contains("Administrator"));
        // A sole admin cannot be deleted from another admin's view either.
        let html = admin_users_page(&admin, &users[..2], 1, Some("err"));
        assert!(html.contains("err"));
    }
}
