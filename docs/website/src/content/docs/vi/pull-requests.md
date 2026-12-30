---
title: "Pull request"
description: "Duyệt các pull request đang mở của một dự án, đọc check, diff và bình luận hiện có, đồng thời tự động hóa việc xem xét bằng quy trình."
---

Chế độ xem pull request chỉ đọc. Nó liệt kê các pull request đang mở của một dự án và hiển thị check, diff, trạng thái xem xét cùng bình luận hiện có của từng pull request. Garcon không có kết nối kho, không tự động xem xét và không có bộ kích hoạt pull request, và chế độ xem này không bao giờ bình luận hay đăng nội dung.

## Mở một dự án {#open-a-project}

Chọn một cuộc trò chuyện, hoặc một dự án trong [Git](/vi/git/), và chọn **Mở PR** trong menu cuộc trò chuyện hiện tại. Bạn cũng có thể mở **Pull request** từ menu thêm của cửa sổ. Chế độ xem theo dự án đã chọn trên trình thực thi của nó và đọc kho mã nguồn bằng đăng nhập `gh` của trình thực thi đó, nên không có gì cần kết nối hay cấu hình thêm.

Trình thực thi đó cần cài `gh` và đăng nhập dưới tài khoản chạy Garcon, đồng thời bản checkout phải tồn tại ở đó. Một dự án trên trình thực thi từ xa vẫn nằm trên trình thực thi đó. Để xem dự án khác, dùng các điều khiển trình thực thi và thư mục ở đầu chế độ xem. Khi chưa chọn dự án nào, hãy chọn một dự án trước.

## Đọc một pull request {#read-a-pull-request}

Duyệt các nhóm **Cần tôi xem xét**, **Cần nhóm tôi xem xét**, **Do tôi tạo** và **Các PR khác đang mở**, hoặc tìm và dán liên kết pull request. Chọn một pull request để đọc **Tổng quan**, **Thay đổi** và **Check** của nó. Bình luận xem xét hiện có xuất hiện trên diff giống như trên GitHub. **Mở trên GitHub** mở pull request trên máy chủ GitHub của nó. Chọn **Làm mới** để cập nhật danh sách. Chuyển sang dự án hoặc trình thực thi khác sẽ đóng pull request đang mở.

## Kiểm tra trạng thái GitHub CLI {#check-github-cli-status}

Mở **Cài đặt > Máy chủ > GitHub**. Mỗi trình thực thi hiển thị GitHub CLI đã cài và xác thực chưa, chẳng hạn **Đã kết nối bằng tài khoản login@host** hoặc **Chưa xác thực**. Chọn **Làm mới** để kiểm tra lại. Khi trình thực thi chưa xác thực, thẻ hiển thị lệnh `gh auth login` cần chạy trên trình thực thi đó. Trang này chỉ báo trạng thái. Nó không có thiết lập và không liên kết gì.

## Tự động hóa việc xem xét bằng quy trình {#automate-reviews-with-a-workflow}

Garcon không tự bắt đầu việc xem xét nào. Để xem xét mỗi pull request mới, hãy viết một [quy trình](/vi/workflows/#watching-for-pull-requests) với tác nhân thông thường có thể truy cập GitHub qua `gh` hoặc API. Hãy nhắc nó chờ đợi, kiểm tra lại cho đến khi thấy pull request mới rồi phát tín hiệu quy trình. Thêm một tác nhân xem xét cho mỗi tín hiệu và một bước quyết định ở nơi bạn muốn kiểm soát. Bước Shell là một cách tùy chọn để chạy kiểm tra.
