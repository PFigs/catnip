import unittest

from web_serve import allowed

PAGE = {"Host": "localhost:8417", "Sec-Fetch-Site": "same-origin", "X-Catnip": "1"}


class Allowed(unittest.TestCase):
    def test_the_page_itself_may_use_the_token(self):
        self.assertTrue(allowed(PAGE, 8417))
        self.assertTrue(allowed({**PAGE, "Host": "127.0.0.1:8417", "Origin": "http://127.0.0.1:8417"}, 8417))

    def test_another_site_may_not(self):
        self.assertFalse(allowed({**PAGE, "Sec-Fetch-Site": "cross-site"}, 8417))
        self.assertFalse(allowed({**PAGE, "Origin": "https://evil.example"}, 8417))
        self.assertFalse(allowed({k: v for k, v in PAGE.items() if k != "X-Catnip"}, 8417))

    def test_a_name_that_points_at_this_machine_may_not(self):
        self.assertFalse(allowed({**PAGE, "Host": "evil.example:8417"}, 8417))
        self.assertFalse(allowed({**PAGE, "Host": "localhost:9999"}, 8417))


if __name__ == "__main__":
    unittest.main()
